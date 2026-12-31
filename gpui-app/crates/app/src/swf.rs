//! SWF tools. The document stays alive when navigating between pages.
mod inspector;
#[path = "swf/recorder_build.rs"]
mod recorder_build;
use inspector::{Inspector, Movie};
use crate::ini_highlighter::{IniColors, IniHighlighter};
use gpui_kit::base::input::EditorState;
use gpui_kit::base::{VirtualListScrollHandle, h_flex, v_flex, v_virtual_list};
use gpui_kit::component::{
    input::{Editor, Input, InputEvent, InputState},
    list::ListItem,
    tree::{tree, TreeItem, TreeState},
    ActiveTheme as _, Sizable as _,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use trovepal_core::{i18n::{t, tf}, tmod};
use trovepal_swf::{
    AssetInfo, AssetKind, AssetPreview, Document, Engine, Output, Preview, Source, ThumbnailPreview,
};

#[derive(Default)]
struct Folder {
    folders: BTreeMap<String, Folder>,
    files: Vec<TreeItem>,
}
impl Folder {
    fn items(self, prefix: &str) -> Vec<TreeItem> {
        self.folders
            .into_iter()
            .map(|(label, folder)| {
                let id = format!("{prefix}/{label}");
                let children = folder.items(&id);
                TreeItem::new(id, label).expanded(false).children(children)
            })
            .chain(self.files)
            .collect()
    }
}
type Archive = (PathBuf, tmod::FileInfo);
enum Opened {
    Movie(Box<Document>, Option<Archive>, Option<Movie>),
    Binary(String, String),
    Choose(PathBuf, Vec<tmod::FileInfo>),
}
fn load(path: PathBuf, entry: Option<tmod::FileInfo>, engine: Engine) -> Result<Opened, String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut archive = None;
    let (name, bytes) = if name.to_ascii_lowercase().ends_with(".tmod") {
        let selected = if let Some(file) = entry {
            file
        } else {
            let mut files: Vec<_> = tmod::read_header(&path)?
                .files
                .into_iter()
                .filter(|f| f.path.to_ascii_lowercase().ends_with(".swf"))
                .collect();
            match files.len() {
                0 => return Err(t("swf.bad")),
                1 => files.remove(0),
                _ => return Ok(Opened::Choose(path, files)),
            }
        };
        let bytes = tmod::swf_bytes(&path, &selected)?;
        archive = Some((path, selected.clone()));
        (
            selected
                .path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_string(),
            bytes,
        )
    } else if name.to_ascii_lowercase().ends_with(".swf") {
        use std::io::Read;
        let mut bytes = vec![];
        std::fs::File::open(path)
            .and_then(|f| {
                f.take(trovepal_swf::MAX_BYTES as u64 + 1)
                    .read_to_end(&mut bytes)
            })
            .map_err(|e| e.to_string())?;
        (name, bytes)
    } else {
        return Err(t("swf.bad"));
    };
    if let Some(text) = trovepal_swf::binary_preview(&bytes) {
        return Ok(Opened::Binary(format!("{name} · {} B", bytes.len()), text));
    }
    let tmod_base = archive.as_ref().and_then(|(p, _)| {
        p.file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
    });
    let movie = Movie::from_bytes(&name, &bytes, tmod_base);
    Document::open(name, bytes, engine).map(|doc| Opened::Movie(Box::new(doc), archive, movie))
}

fn asset_key(a: &AssetInfo) -> String {
    format!("asset:{}:{}", a.tag, a.id)
}

/// Gallery thumbnails are downsampled to ~2x the 164x108 card area so huge
/// SWF bitmaps never allocate full-resolution textures in the grid view.
const GALLERY_MAX_W: f32 = 296.;
const GALLERY_MAX_H: f32 = 192.;
const GAL_CARD_W: f32 = 164.;
const GAL_GAP: f32 = 10.;
const GAL_PAD: f32 = 12.;
const GAL_VISUAL_CARD_H: f32 = 162.;
const GAL_TEXT_CARD_H: f32 = 50.;

#[derive(Clone)]
enum PreviewImage {
    Encoded(Arc<gpui_kit::Image>),
    Rendered(Arc<gpui_kit::gpui::RenderImage>),
}

impl PreviewImage {
    fn same_image(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Encoded(a), Self::Encoded(b)) => Arc::ptr_eq(a, b) || a.id() == b.id(),
            (Self::Rendered(a), Self::Rendered(b)) => Arc::ptr_eq(a, b) || a.id == b.id,
            _ => false,
        }
    }

    fn into_img(self) -> gpui_kit::Img {
        match self {
            Self::Encoded(image) => gpui_kit::img(image),
            Self::Rendered(image) => gpui_kit::img(image),
        }
    }

    fn release(self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Encoded(image) => {
                if let Some(render) = image.clone().get_render_image(window, cx) {
                    let _ = window.drop_image(render);
                }
                image.remove_asset(cx);
            }
            Self::Rendered(render) => {
                let _ = window.drop_image(render);
            }
        }
    }
}

fn image_format(ext: &str) -> gpui_kit::ImageFormat {
    match ext {
        ".jpg" => gpui_kit::ImageFormat::Jpeg,
        ".gif" => gpui_kit::ImageFormat::Gif,
        ".svg" => gpui_kit::ImageFormat::Svg,
        _ => gpui_kit::ImageFormat::Png,
    }
}

fn build_gallery_image_from_thumb(thumb: ThumbnailPreview) -> Option<ImagePreview> {
    match thumb {
        ThumbnailPreview::Rgba {
            width,
            height,
            rgba,
            ext,
            has_alpha,
            byte_len,
        } => {
            let render = crate::thumbs::downsample_rgba(rgba, width, height, GALLERY_MAX_W, GALLERY_MAX_H)?;
            Some(ImagePreview {
                width,
                height,
                ext,
                has_alpha,
                byte_len,
                image: PreviewImage::Rendered(render),
            })
        }
        ThumbnailPreview::Svg {
            width,
            height,
            bytes,
            byte_len,
        } => Some(ImagePreview {
            width,
            height,
            ext: ".svg",
            has_alpha: true,
            byte_len,
            image: PreviewImage::Encoded(Arc::new(gpui_kit::Image::from_bytes(
                gpui_kit::ImageFormat::Svg,
                bytes,
            ))),
        }),
    }
}

type AssetNav = (usize, usize, Option<AssetInfo>, Option<AssetInfo>);

fn compute_asset_nav(doc: &Document, cur: &AssetInfo) -> Option<AssetNav> {
    let mut total = 0usize;
    let mut pos = None;
    let mut prev = None;
    let mut next = None;
    let mut last: Option<&AssetInfo> = None;
    for a in doc.assets.iter().filter(|a| a.kind == cur.kind) {
        if let Some(p) = pos {
            if total == p + 1 && next.is_none() {
                next = Some(a.clone());
            }
        }
        if a == cur {
            pos = Some(total);
            prev = last.cloned();
        }
        last = Some(a);
        total += 1;
    }
    pos.map(|p| (p + 1, total, prev, next))
}

#[derive(Clone)]
struct ImagePreview {
    width: u32,
    height: u32,
    ext: &'static str,
    has_alpha: bool,
    byte_len: usize,
    image: PreviewImage,
}

#[derive(Clone)]
enum CachedAsset {
    Image(ImagePreview),
    Text(String),
}

#[derive(Clone)]
struct GalleryItem {
    asset: AssetInfo,
    label: String,
    preview: Option<ImagePreview>,
}

fn category_from_id(id: &str) -> Option<(AssetKind, &'static str)> {
    match id {
        "cat:shapes" => Some((AssetKind::Shape, "swf.cat.shapes")),
        "cat:sprites" => Some((AssetKind::Sprite, "swf.cat.sprites")),
        "cat:texts" => Some((AssetKind::Text, "swf.cat.texts")),
        "cat:images" => Some((AssetKind::Image, "swf.cat.images")),
        "cat:fonts" => Some((AssetKind::Font, "swf.cat.fonts")),
        "cat:buttons" => Some((AssetKind::Button, "swf.cat.buttons")),
        "cat:sounds" => Some((AssetKind::Sound, "swf.cat.sounds")),
        "cat:other" => Some((AssetKind::Binary, "swf.cat.other")),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum SwfSection {
    #[default]
    Preview,
    Source,
    SimPack,
}

pub struct Workspace {
    game_dir: Option<PathBuf>,
    section: SwfSection,
    export_modal: bool,
    recorder_busy: bool,
    sim_pack_count: Option<usize>,
    sim_pack_url: Entity<InputState>,
    sim_pack_anon: Entity<InputState>,
    shared_world: Arc<std::sync::Mutex<serde_json::Value>>,
    shared_events: Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
    movie: Option<Movie>,
    inspector: Option<Entity<Inspector>>,
    doc: Option<Arc<Document>>,
    binary: Option<String>,
    file_index: HashMap<String, Source>,
    asset_index: HashMap<String, AssetInfo>,
    file_search_keys: Vec<(String, String)>,
    asset_search_keys: Vec<(String, String)>,
    archive: Option<Archive>,
    choices: Option<(PathBuf, Vec<tmod::FileInfo>)>,
    tree: Entity<TreeState>,
    search: Entity<InputState>,
    editor: Entity<EditorState>,
    selected: Option<Source>,
    selected_asset: Option<AssetInfo>,
    selected_asset_nav: Option<AssetNav>,
    selected_category: Option<(AssetKind, &'static str)>,
    last_tree_id: Option<SharedString>,
    gallery_items: Vec<GalleryItem>,
    gallery_scroll: VirtualListScrollHandle,
    image_preview: Option<ImagePreview>,
    cache: VecDeque<(Source, Arc<Preview>)>,
    asset_cache: VecDeque<(AssetInfo, CachedAsset)>,
    gallery_cache: VecDeque<(AssetInfo, ImagePreview)>,
    revision: u64,
    search_rev: u64,
    loading: bool,
    exporting: bool,
    scripts: bool,
    page_visible: bool,
    status: String,
    diagnostics: String,
    folder: Option<PathBuf>,
    _subscriptions: Vec<Subscription>,
}
impl Workspace {
    pub(crate) fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| {
            s.set_placeholder(crate::pages::t_shared("swf.search"), window, cx);
        });
        self.sim_pack_url.update(cx, |s, cx| {
            s.set_placeholder(crate::pages::t_shared("swf.live.simPackUrlHint"), window, cx);
        });
        self.sim_pack_anon.update(cx, |s, cx| {
            s.set_placeholder(crate::pages::t_shared("swf.live.simPackAnonHint"), window, cx);
        });
    }

    pub(crate) fn enter(&mut self) {
        self.page_visible = true;
        self.sim_pack_count = trovepal_core::sim_pack::load_installed()
            .ok()
            .flatten()
            .map(|p| p.scenes.len());
    }
    pub(crate) fn stop_preview(&mut self, cx: &mut Context<Self>) {
        self.inspector.take();
        cx.notify();
    }
    pub(crate) fn leave(&mut self, cx: &mut Context<Self>) {
        self.page_visible = false;
        self.stop_preview(cx);
    }
    pub(crate) fn game_dir(&mut self, dir: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.game_dir != dir {
            self.stop_preview(cx);
            self.game_dir = dir;
        }
    }
    fn start_preview(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !should_auto_start(
            true,
            self.page_visible,
            self.doc.is_some(),
            self.movie.is_some(),
            self.inspector.is_some(),
        ) {
            return;
        }
        let Some(movie) = self.movie.clone() else {
            return;
        };
        let dir = self.game_dir.clone();
        let world = self.shared_world.clone();
        let events = self.shared_events.clone();
        self.inspector = Some(cx.new(|cx| Inspector::new(movie, dir, world, events, w, cx)));
        cx.notify();
    }
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("swf.search")));
        let tree = cx.new(|cx| TreeState::new(cx));
        let editor = Self::source_editor("", window, cx);
        let subs = vec![
            cx.subscribe(&search, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_rev = this.search_rev.wrapping_add(1);
                    let rev = this.search_rev;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        this.update(cx, |this, cx| {
                            if this.search_rev == rev {
                                this.refresh(cx);
                            }
                        })
                        .ok();
                    })
                    .detach();
                }
            }),
            cx.observe_in(&tree, window, |this, state, window, cx| {
                let Some(id) = state.read(cx).selected_item().map(|v| v.id.clone()) else {
                    return;
                };
                if this.last_tree_id.as_ref() == Some(&id) {
                    return;
                }
                this.last_tree_id = Some(id.clone());
                if let Some((path, entries)) = &this.choices {
                    if let Ok(ix) = id.parse::<usize>() {
                        if let Some(entry) = entries.get(ix) {
                            this.request(path.clone(), Some(entry.clone()), window, cx)
                        }
                    }
                } else if this.doc.is_some() {
                    if let Some(cat) = category_from_id(id.as_ref()) {
                        if this.selected_category != Some(cat) || this.selected_asset.is_some() {
                            this.select_category(cat.0, cat.1, window, cx)
                        }
                    } else if let Some(file) = this.file_index.get(id.as_ref()).cloned() {
                        if this.selected.as_ref() != Some(&file) {
                            this.select(file, window, cx)
                        }
                    } else if let Some(asset) = this.asset_index.get(id.as_ref()).cloned() {
                        if this.selected_asset.as_ref() != Some(&asset) {
                            this.select_asset(asset, window, cx)
                        }
                    }
                }
            }),
        ];
        let sim_pack_count = trovepal_core::sim_pack::load_installed()
            .ok()
            .flatten()
            .map(|p| p.scenes.len());
        let sim_pack_url = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(trovepal_core::sim_pack::load_sim_pack_url())
                .placeholder(t("swf.live.simPackUrlHint"))
        });
        let sim_pack_anon = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("swf.live.simPackAnonHint"))
        });
        Self {
            game_dir: None,
            section: SwfSection::Preview,
            export_modal: false,
            recorder_busy: false,
            sim_pack_count,
            sim_pack_url,
            sim_pack_anon,
            shared_world: Arc::new(std::sync::Mutex::new(serde_json::Value::Null)),
            shared_events: Arc::new(std::sync::Mutex::new(Vec::new())),
            movie: None,
            inspector: None,
            doc: None,
            binary: None,
            file_index: HashMap::new(),
            asset_index: HashMap::new(),
            file_search_keys: Vec::new(),
            asset_search_keys: Vec::new(),
            archive: None,
            choices: None,
            tree,
            search,
            editor,
            selected: None,
            selected_asset: None,
            selected_asset_nav: None,
            selected_category: None,
            last_tree_id: None,
            gallery_items: Vec::new(),
            gallery_scroll: VirtualListScrollHandle::new(),
            image_preview: None,
            cache: VecDeque::new(),
            asset_cache: VecDeque::new(),
            gallery_cache: VecDeque::new(),
            revision: 0,
            search_rev: 0,
            loading: false,
            exporting: false,
            scripts: true,
            page_visible: true,
            status: String::new(),
            diagnostics: String::new(),
            folder: None,
            _subscriptions: subs,
        }
    }
    fn rebuild_indexes(&mut self, doc: &Document) {
        self.file_index = doc.files.iter().map(|f| (key(f), f.clone())).collect();
        self.asset_index = doc
            .assets
            .iter()
            .map(|a| (asset_key(a), a.clone()))
            .collect();
        self.file_search_keys = doc
            .files
            .iter()
            .map(|f| {
                let lower = f.path.to_lowercase();
                let dotted = lower.replace('/', ".");
                (lower, dotted)
            })
            .collect();
        self.asset_search_keys = doc
            .assets
            .iter()
            .map(|a| {
                let label = a.label();
                let lower = label.to_lowercase();
                (label, lower)
            })
            .collect();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let q = self.search.read(cx).value().trim().to_lowercase();
        let has_q = !q.is_empty();
        let items: Vec<TreeItem> = if let Some((_, files)) = &self.choices {
            let mut root = Folder::default();
            for (i, file) in files.iter().enumerate() {
                if !has_q || file.path.to_lowercase().contains(&q) {
                    root.files
                        .push(TreeItem::new(i.to_string(), file.path.clone()))
                }
            }
            root.items("")
        } else if let Some(doc) = &self.doc {
            let mut cats: Vec<TreeItem> = Vec::new();
            let auto_expand = has_q;
            let asset_cats: &[(AssetKind, &str, &str)] = &[
                (AssetKind::Shape, "shapes", "swf.cat.shapes"),
                (AssetKind::Sprite, "sprites", "swf.cat.sprites"),
                (AssetKind::Text, "texts", "swf.cat.texts"),
                (AssetKind::Image, "images", "swf.cat.images"),
                (AssetKind::Font, "fonts", "swf.cat.fonts"),
                (AssetKind::Button, "buttons", "swf.cat.buttons"),
                (AssetKind::Sound, "sounds", "swf.cat.sounds"),
                (AssetKind::Binary, "other", "swf.cat.other"),
            ];
            for &(kind, cat_id, label_key) in asset_cats {
                let label = t(label_key);
                let cat_matches = has_q && label.to_lowercase().contains(q.as_str());
                let mut children = Vec::new();
                for (ix, asset) in doc.assets.iter().enumerate() {
                    if asset.kind != kind {
                        continue;
                    }
                    let (item_label, item_lower) = match self.asset_search_keys.get(ix) {
                        Some((l, low)) => (l.clone(), low.as_str()),
                        None => continue,
                    };
                    if has_q && !cat_matches && !item_lower.contains(q.as_str()) {
                        continue;
                    }
                    children.push(TreeItem::new(asset_key(asset), item_label));
                }
                if !children.is_empty() {
                    cats.push(
                        TreeItem::new(format!("cat:{cat_id}"), label)
                            .expanded(auto_expand)
                            .children(children),
                    );
                }
            }

            let scripts_label = t("swf.cat.scripts");
            let scripts_cat_matches = has_q && scripts_label.to_lowercase().contains(q.as_str());
            let mut scripts = Folder::default();
            for (ix, file) in doc.files.iter().enumerate() {
                if has_q && !scripts_cat_matches {
                    let hit = self
                        .file_search_keys
                        .get(ix)
                        .is_some_and(|(low, dot)| low.contains(q.as_str()) || dot.contains(q.as_str()));
                    if !hit {
                        continue;
                    }
                }
                let mut parts = file.path.split('/').peekable();
                let mut folder = &mut scripts;
                while let Some(part) = parts.next() {
                    if parts.peek().is_none() {
                        folder.files.push(TreeItem::new(key(file), part.to_owned()));
                        break;
                    }
                    folder = folder.folders.entry(part.into()).or_default();
                }
            }
            let script_items = scripts.items("cat:scripts");
            if !script_items.is_empty() {
                cats.push(
                    TreeItem::new("cat:scripts", scripts_label)
                        .expanded(auto_expand)
                        .children(script_items),
                );
            }
            cats
        } else {
            Vec::new()
        };
        self.tree.update(cx, |s, cx| {
            s.set_selected_index(None, cx);
            s.set_items(items, cx)
        });
        cx.notify()
    }
    // Editor::set_value resets the syntax adapter. Initialize each readonly buffer
    // with its source and theme before first layout so highlights survive.
    fn source_editor(
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        cx.new(|cx| {
            let value = if text.contains('\r') {
                text.replace("\r\n", "\n")
            } else {
                text.to_owned()
            };
            let mut state = EditorState::new(window, cx)
                .default_value(value)
                .line_number(true)
                .folding(true);
            let palette = crate::theme::palette(
                crate::theme::active_skin(),
                cx.theme().mode != gpui_kit::component::ThemeMode::Light,
            );
            let mut colors = IniColors::from_palette(&palette);
            colors.key = palette.good_text;
            state.set_highlighter_factory(
                std::rc::Rc::new(move |_| Some(Box::new(IniHighlighter::as3(colors)))),
                cx,
            );
            state.set_highlighter("as3", cx);
            state
        })
    }
    fn set_text(&mut self, text: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.editor = Self::source_editor(text, w, cx);
    }
    fn is_image_referenced(&self, candidate: &PreviewImage) -> bool {
        if self
            .image_preview
            .as_ref()
            .is_some_and(|p| p.image.same_image(candidate))
        {
            return true;
        }
        if self.gallery_items.iter().any(|item| {
            item.preview
                .as_ref()
                .is_some_and(|p| p.image.same_image(candidate))
        }) {
            return true;
        }
        if self.asset_cache.iter().any(|(_, cached)| match cached {
            CachedAsset::Image(p) => p.image.same_image(candidate),
            CachedAsset::Text(_) => false,
        }) {
            return true;
        }
        self.gallery_cache
            .iter()
            .any(|(_, p)| p.image.same_image(candidate))
    }

    fn release_unused_image(&self, image: PreviewImage, w: &mut Window, cx: &mut App) {
        if !self.is_image_referenced(&image) {
            image.release(w, cx);
        }
    }

    fn clear_gallery_items(&mut self, w: &mut Window, cx: &mut App) {
        let old = std::mem::take(&mut self.gallery_items);
        for item in old {
            if let Some(preview) = item.preview {
                self.release_unused_image(preview.image, w, cx);
            }
        }
    }

    fn set_image_preview(&mut self, next: Option<ImagePreview>, w: &mut Window, cx: &mut App) {
        if let Some(old) = self.image_preview.take() {
            let keep = next
                .as_ref()
                .is_some_and(|p| p.image.same_image(&old.image));
            if !keep {
                self.release_unused_image(old.image, w, cx);
            }
        }
        self.image_preview = next;
    }

    fn reset(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.inspector.take();
        self.export_modal = false;
        self.section = SwfSection::Preview;
        self.movie = None;
        self.revision += 1;
        self.search_rev = self.search_rev.wrapping_add(1);
        self.loading = false;
        self.doc = None;
        self.binary = None;
        let _ = std::mem::take(&mut self.file_index);
        let _ = std::mem::take(&mut self.asset_index);
        let _ = std::mem::take(&mut self.file_search_keys);
        let _ = std::mem::take(&mut self.asset_search_keys);
        self.selected = None;
        self.selected_asset = None;
        self.selected_asset_nav = None;
        self.selected_category = None;
        self.last_tree_id = None;
        let old_gallery = std::mem::take(&mut self.gallery_items);
        let old_preview = self.image_preview.take();
        self.choices = None;
        let _ = std::mem::take(&mut self.cache);
        let old_asset_cache = std::mem::take(&mut self.asset_cache);
        let old_gallery_cache = std::mem::take(&mut self.gallery_cache);
        self.diagnostics = String::new();
        self.status = String::new();

        for item in old_gallery {
            if let Some(preview) = item.preview {
                preview.image.release(w, cx);
            }
        }
        if let Some(preview) = old_preview {
            preview.image.release(w, cx);
        }
        for (_, cached) in old_asset_cache {
            if let CachedAsset::Image(preview) = cached {
                preview.image.release(w, cx);
            }
        }
        for (_, preview) in old_gallery_cache {
            preview.image.release(w, cx);
        }

        self.search
            .update(cx, |s, cx| s.set_value(String::new(), w, cx));
        self.set_text("", w, cx);
        self.refresh(cx)
    }
    pub fn open(&mut self, path: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.request(path, None, w, cx)
    }
    fn request(
        &mut self,
        path: PathBuf,
        entry: Option<tmod::FileInfo>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reset(w, cx);
        self.loading = true;
        let ticket = self.revision;
        let engine = Engine::Fd;
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { guard(|| load(path, entry, engine)) })
                .await;
            this.update_in(cx, |this, w, cx| {
                if ticket != this.revision {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(Opened::Choose(p, list)) => this.choices = Some((p, list)),
                    Ok(Opened::Binary(label, text)) => {
                        this.binary = Some(label);
                        this.status = t("swf.binaryPreview");
                        this.set_text(&text, w, cx);
                    }
                    Ok(Opened::Movie(doc, archive, movie)) => {
                        this.movie = movie;
                        this.archive = archive;
                        this.export_modal = false;
                        this.section = if this.movie.is_some() {
                            SwfSection::Preview
                        } else {
                            SwfSection::Source
                        };
                        this.diagnostics = doc.warnings.join("\n");
                        this.rebuild_indexes(&doc);
                        this.doc = Some(Arc::from(doc));
                        if this.section == SwfSection::Preview {
                            this.start_preview(w, cx);
                        }
                    }
                    Err(e) => this.status = e,
                }
                this.refresh(cx)
            })
            .ok();
        })
        .detach()
    }
    fn select(&mut self, file: Source, w: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.clone() else { return };
        self.revision += 1;
        let ticket = self.revision;
        self.selected = Some(file.clone());
        self.selected_asset = None;
        self.selected_asset_nav = None;
        self.selected_category = None;
        self.last_tree_id = None;
        self.clear_gallery_items(w, cx);
        self.set_image_preview(None, w, cx);
        self.loading = true;
        self.status.clear();
        self.set_text("", w, cx);
        cx.notify();
        let cached = self
            .cache
            .iter()
            .position(|(f, _)| f == &file)
            .and_then(|i| self.cache.remove(i));
        cx.spawn_in(w, async move |this, cx| {
            let result = if let Some((_, p)) = cached {
                Ok(p)
            } else {
                cx.background_executor()
                    .spawn(async move { guard(|| doc.preview_for_editor(&file).map(Arc::new)) })
                    .await
            };
            this.update_in(cx, |this, w, cx| {
                if this.revision != ticket {
                    return;
                }
                this.loading = false;
                this.diagnostics = this.doc.as_ref().unwrap().warnings.join("\n");
                match result {
                    Ok(p) => {
                        this.set_text(&p.text, w, cx);
                        if !p.diagnostics.is_empty() {
                            this.diagnostics.push('\n');
                            this.diagnostics.push_str(&p.diagnostics)
                        }
                        this.cache.push_back((this.selected.clone().unwrap(), p));
                        while this.cache.len() > 24
                            || this.cache.iter().map(|(_, p)| p.text.len()).sum::<usize>() > 8 << 20
                        {
                            this.cache.pop_front();
                        }
                    }
                    Err(e) => this.status = e,
                }
                cx.notify()
            })
            .ok();
        })
        .detach()
    }
    fn select_category(
        &mut self,
        kind: AssetKind,
        label: &'static str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.doc.clone() else { return };
        self.revision += 1;
        let ticket = self.revision;
        self.selected = None;
        self.selected_asset = None;
        self.selected_asset_nav = None;
        self.selected_category = Some((kind, label));
        self.set_image_preview(None, w, cx);
        self.status.clear();

        let assets: Vec<AssetInfo> = doc
            .assets
            .iter()
            .filter(|a| a.kind == kind)
            .cloned()
            .collect();
        let mut to_decode = Vec::new();
        let is_visual = matches!(kind, AssetKind::Image | AssetKind::Shape | AssetKind::Sprite);
        let new_gallery: Vec<GalleryItem> = assets
            .into_iter()
            .enumerate()
            .map(|(ix, asset)| {
                let preview = if is_visual {
                    match self.gallery_cache.iter().find(|(a, _)| a == &asset) {
                        Some((_, p)) => Some(p.clone()),
                        None => {
                            to_decode.push((ix, asset.clone()));
                            None
                        }
                    }
                } else {
                    None
                };
                let label = asset.label();
                GalleryItem {
                    asset,
                    label,
                    preview,
                }
            })
            .collect();
        let old_gallery = std::mem::replace(&mut self.gallery_items, new_gallery);
        for item in old_gallery {
            if let Some(preview) = item.preview {
                self.release_unused_image(preview.image, w, cx);
            }
        }
        self.gallery_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.loading = !to_decode.is_empty();
        cx.notify();

        if to_decode.is_empty() {
            return;
        }
        cx.spawn_in(w, async move |this, cx| {
            let mut dirty = 0usize;
            let mut last_notify = Instant::now();
            for (ix, asset) in to_decode {
                let doc = doc.clone();
                let asset_for_bg = asset.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        guard(|| {
                            doc.preview_thumbnail(&asset_for_bg)
                                .map(|opt| opt.and_then(build_gallery_image_from_thumb))
                        })
                    })
                    .await;
                let keep_going = this
                    .update_in(cx, |this, w, cx| {
                        if this.revision != ticket {
                            if let Ok(Some(preview)) = res {
                                preview.image.release(w, cx);
                            }
                            return false;
                        }
                        if let Ok(Some(preview)) = res {
                            if let Some(item) = this.gallery_items.get_mut(ix) {
                                item.preview = Some(preview.clone());
                            }
                            this.gallery_cache.push_back((asset, preview));
                            while this.gallery_cache.len() > 64 {
                                if let Some((_, evicted)) = this.gallery_cache.pop_front() {
                                    this.release_unused_image(evicted.image, w, cx);
                                }
                            }
                            dirty += 1;
                            if dirty >= 8 || last_notify.elapsed() >= Duration::from_millis(48) {
                                dirty = 0;
                                last_notify = Instant::now();
                                cx.notify();
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
            let _ = this.update_in(cx, |this, _, cx| {
                if this.revision == ticket {
                    this.loading = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn select_asset(&mut self, asset: AssetInfo, w: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.clone() else { return };
        self.revision += 1;
        let ticket = self.revision;
        self.selected = None;
        self.selected_asset = Some(asset.clone());
        self.selected_asset_nav = compute_asset_nav(&doc, &asset);
        self.selected_category = None;
        self.clear_gallery_items(w, cx);
        self.status.clear();
        let item_id: SharedString = asset_key(&asset).into();
        if self.last_tree_id.as_ref() != Some(&item_id) {
            self.last_tree_id = Some(item_id.clone());
            let target_item = TreeItem::new(item_id.clone(), asset.label());
            self.tree.update(cx, |s, cx| {
                s.set_selected_item(Some(&target_item), cx);
                if let Some(ix) = s.index_of(&item_id) {
                    s.scroll_to_item(ix, gpui_kit::ScrollStrategy::Center);
                }
            });
        }
        if let Some(pos) = self.asset_cache.iter().position(|(a, _)| a == &asset) {
            let (a, cached) = self.asset_cache.remove(pos).unwrap();
            self.loading = false;
            match &cached {
                CachedAsset::Image(preview) => {
                    self.set_image_preview(Some(preview.clone()), w, cx);
                }
                CachedAsset::Text(text) => {
                    self.set_image_preview(None, w, cx);
                    self.set_text(text, w, cx);
                }
            }
            self.asset_cache.push_back((a, cached));
            cx.notify();
            return;
        }
        self.loading = true;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { guard(|| doc.preview_asset(&asset)) })
                .await;
            this.update_in(cx, |this, w, cx| {
                if this.revision != ticket {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(AssetPreview::Image {
                        width,
                        height,
                        ext,
                        has_alpha,
                        bytes,
                        byte_len,
                    }) => {
                        let image = PreviewImage::Encoded(Arc::new(gpui_kit::Image::from_bytes(
                            image_format(ext),
                            bytes,
                        )));
                        let preview = ImagePreview {
                            width,
                            height,
                            ext,
                            has_alpha,
                            byte_len,
                            image,
                        };
                        this.set_image_preview(Some(preview.clone()), w, cx);
                        if let Some(a) = this.selected_asset.clone() {
                            this.asset_cache
                                .push_back((a, CachedAsset::Image(preview)));
                        }
                    }
                    Ok(AssetPreview::Text { text }) => {
                        this.set_image_preview(None, w, cx);
                        this.set_text(&text, w, cx);
                        if let Some(a) = this.selected_asset.clone() {
                            this.asset_cache.push_back((a, CachedAsset::Text(text)));
                        }
                    }
                    Err(e) => {
                        this.set_image_preview(None, w, cx);
                        this.status = e;
                    }
                }
                while this.asset_cache.len() > 48 {
                    if let Some((_, CachedAsset::Image(evicted))) = this.asset_cache.pop_front() {
                        this.release_unused_image(evicted.image, w, cx);
                    }
                }
                cx.notify()
            })
            .ok();
        })
        .detach()
    }
    fn pick(&mut self, output: Option<Output>, write_back: bool, w: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: write_back || output.is_none(),
            directories: !write_back && output.is_some(),
            multiple: false,
            prompt: Some(
                t(if write_back {
                    "swf.editedSource"
                } else if output.is_some() {
                    "swf.dest"
                } else {
                    "swf.open"
                })
                .into(),
            ),
        });
        let archive = self.archive.clone();
        let doc = self.doc.clone();
        let selected = self.selected.clone();
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            if let Some(mode) = output {
                let Some(doc) = doc else { return };
                let animate = if matches!(mode, Output::Project)
                    && std::env::var_os("SWF_ANIMATE").is_none_or(|s| s.is_empty())
                {
                    let Ok(prompt) = this.update(cx, |_, cx| {
                        cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some(t("swf.animateFolder").into()),
                        })
                    }) else {
                        return;
                    };
                    let Ok(Ok(Some(mut paths))) = prompt.await else {
                        return;
                    };
                    let Some(folder) = paths.pop() else { return };
                    Some(folder)
                } else {
                    None
                };
                if !this
                    .update(cx, |this, cx| {
                        if this.exporting {
                            return false;
                        }
                        this.exporting = true;
                        this.folder = None;
                        this.status.clear();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                {
                    return;
                }
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        guard(|| match animate {
                            _ if write_back => match archive {
                                Some((source, entry)) => doc.write_back_tmod(
                                    &path, animate.as_deref(), |original, movie| {
                                        tmod::replace_swf(&source, &entry, original, movie)
                                    },
                                ),
                                None => doc.write_back(&path, animate.as_deref()),
                            },
                            Some(folder) => doc.export_project(&path, &folder),
                            None => doc.export(&path, mode, selected.as_ref()),
                        })
                    })
                    .await;
                this.update(cx, |this, cx| {
                    this.exporting = false;
                    match result {
                        Ok(dir) => {
                            this.status = dir.display().to_string();
                            this.folder = if write_back { dir.parent().map(PathBuf::from) } else { Some(dir) }
                        }
                        Err(e) => this.status = e,
                    }
                    cx.notify()
                })
                .ok();
            } else {
                this.update_in(cx, |this, w, cx| this.open(path, w, cx))
                    .ok();
            }
        })
        .detach()
    }
}
#[cfg(test)]
fn matches_query(path: &str, query: &str) -> bool {
    let path = path.to_lowercase();
    path.contains(query) || path.replace('/', ".").contains(query)
}
fn key(file: &Source) -> String {
    format!("{}:{}", file.tag, file.path)
}
fn guard<T>(job: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
        .unwrap_or_else(|_| Err("SWF processing failed".into()))
}

impl Workspace {
    fn build_recorder_dialog(&mut self, cx: &mut Context<Self>) {
        if self.recorder_busy {
            return;
        }
        let Some(game_dir) = self.game_dir.clone() else {
            self.status = t("swf.live.genRecorderNoGame");
            cx.notify();
            return;
        };
        let start = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let save = cx.prompt_for_new_path(&start, Some("TrovePalParamRecorder.tmod"));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(out_path))) = save.await else {
                return;
            };
            let ok = this
                .update(cx, |this, cx| {
                    if this.recorder_busy {
                        return false;
                    }
                    this.recorder_busy = true;
                    this.folder = None;
                    this.status = t("swf.live.genRecorderBusy");
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let res = cx
                .background_executor()
                .spawn(async move {
                    guard(|| {
                        recorder_build::build_recorder_tmod(
                            &game_dir,
                            &out_path,
                            None,
                            "TrovePalParamRecorder",
                            "TrovePalTools",
                            false,
                        )
                        .map(|summary| (out_path, summary))
                    })
                })
                .await;
            this.update(cx, |this, cx| {
                this.recorder_busy = false;
                match res {
                    Ok((path, summary)) => {
                        this.status = tf(
                            "swf.live.genRecorderDone",
                            &[summary.instrumented.to_string(), summary.skipped.to_string()],
                        );
                        this.folder = path.parent().map(PathBuf::from);
                    }
                    Err(e) => this.status = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sim_anon_names(&self, cx: &App) -> Vec<String> {
        self.sim_pack_anon
            .read(cx)
            .value()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn convert_cfg_dialog(&mut self, cx: &mut Context<Self>) {
        if self.recorder_busy {
            return;
        }
        let anon = self.sim_anon_names(cx);
        let open = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("swf.live.cfgToJson").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = open.await else {
                return;
            };
            let Some(cfg_path) = paths.into_iter().next() else {
                return;
            };
            let start = cfg_path
                .parent()
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
                .unwrap_or_else(std::env::temp_dir);
            let Ok(save) = this.update(cx, |_, cx| cx.prompt_for_new_path(&start, Some("swf-sim-pack.json"))) else {
                return;
            };
            let Ok(Ok(Some(out_path))) = save.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.recorder_busy = true;
                this.folder = None;
                this.status = t("common.loading");
                cx.notify();
            })
            .ok();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let incoming = trovepal_core::sim_pack::parse_recorder_cfg(&cfg_path, &anon)?;
                    let base = if out_path.is_file() {
                        let raw = std::fs::read_to_string(&out_path)
                            .map_err(|e| format!("读取已有 JSON 失败: {e}"))?;
                        let parsed: trovepal_core::sim_pack::SimPack =
                            serde_json::from_str(raw.trim_start_matches('\u{feff}'))
                                .map_err(|e| format!("解析已有 JSON 失败: {e}"))?;
                        trovepal_core::sim_pack::validate_sim_pack(&parsed)?;
                        Some(parsed)
                    } else {
                        None
                    };
                    let merged = trovepal_core::sim_pack::merge_sim_packs(base, incoming);
                    trovepal_core::sim_pack::validate_sim_pack(&merged)?;
                    let bytes = serde_json::to_vec_pretty(&merged).map_err(|e| e.to_string())?;
                    recorder_build::write_atomic(&out_path, &bytes)?;
                    let text = String::from_utf8_lossy(&bytes);
                    let _ = trovepal_core::sim_pack::install_from_str(&text);
                    Ok::<_, String>((out_path, merged.scenes.len()))
                })
                .await;
            this.update(cx, |this, cx| {
                this.recorder_busy = false;
                match res {
                    Ok((path, count)) => {
                        this.sim_pack_count = Some(count);
                        this.status = tf("swf.live.simPackExported", &[count.to_string()]);
                        this.folder = path.parent().map(PathBuf::from);
                    }
                    Err(e) => this.status = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn import_pack_dialog(&mut self, cx: &mut Context<Self>) {
        if self.recorder_busy {
            return;
        }
        let anon = self.sim_anon_names(cx);
        let open = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t("swf.live.simPackImport").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = open.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update(cx, |this, cx| {
                this.recorder_busy = true;
                this.status = t("common.loading");
                cx.notify();
            })
            .ok();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let is_cfg = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("cfg"));
                    if is_cfg {
                        let incoming = trovepal_core::sim_pack::parse_recorder_cfg(&path, &anon)?;
                        let base = trovepal_core::sim_pack::load_installed().ok().flatten();
                        let merged = trovepal_core::sim_pack::merge_sim_packs(base, incoming);
                        let raw = serde_json::to_string_pretty(&merged).map_err(|e| e.to_string())?;
                        trovepal_core::sim_pack::install_from_str(&raw)
                    } else {
                        trovepal_core::sim_pack::install_from_file(&path)
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                this.recorder_busy = false;
                match res {
                    Ok(pack) => {
                        let count = pack.scenes.len();
                        this.sim_pack_count = Some(count);
                        this.status = tf("swf.live.simPackImported", &[count.to_string()]);
                    }
                    Err(e) => this.status = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn download_pack_dialog(&mut self, cx: &mut Context<Self>) {
        if self.recorder_busy {
            return;
        }
        let url = self.sim_pack_url.read(cx).value().trim().to_owned();
        if let Err(e) = trovepal_core::sim_pack::save_sim_pack_url(&url) {
            self.status = e;
            cx.notify();
            return;
        }
        if url.is_empty() {
            self.status = t("swf.live.simPackUrlHint");
            cx.notify();
            return;
        }
        self.recorder_busy = true;
        self.status = t("swf.live.simPackDownloading");
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::sim_pack::download_and_install(&url) })
                .await;
            this.update(cx, |this, cx| {
                this.recorder_busy = false;
                match res {
                    Ok(pack) => {
                        let count = pack.scenes.len();
                        this.sim_pack_count = Some(count);
                        this.status = tf("swf.live.simPackImported", &[count.to_string()]);
                    }
                    Err(e) => this.status = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn export_pack_dialog(&mut self, cx: &mut Context<Self>) {
        let anon = self.sim_anon_names(cx);
        let Ok(Some(mut pack)) = trovepal_core::sim_pack::load_installed() else {
            return;
        };
        trovepal_core::sim_pack::anonymize_sim_pack(&mut pack, &anon);
        let start = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let save = cx.prompt_for_new_path(&start, Some("swf-sim-pack.json"));
        let count = pack.scenes.len();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(out_path))) = save.await else {
                return;
            };
            let res = serde_json::to_vec_pretty(&pack)
                .map_err(|e| e.to_string())
                .and_then(|bytes| recorder_build::write_atomic(&out_path, &bytes));
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.status = tf("swf.live.simPackExported", &[count.to_string()]);
                        this.folder = out_path.parent().map(PathBuf::from);
                    }
                    Err(e) => this.status = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn clear_pack(&mut self, cx: &mut Context<Self>) {
        match trovepal_core::sim_pack::remove_installed() {
            Ok(()) => {
                self.sim_pack_count = None;
                self.status = t("swf.live.simPackCleared");
            }
            Err(e) => self.status = e,
        }
        cx.notify();
    }
}

impl Workspace {
    fn switch_section(&mut self, next: SwfSection, w: &mut Window, cx: &mut Context<Self>) {
        self.export_modal = false;
        self.section = next;
        match next {
            SwfSection::Preview => {
                if self.doc.is_some() && self.movie.is_some() {
                    self.start_preview(w, cx);
                }
            }
            SwfSection::Source => {
                self.stop_preview(cx);
            }
            SwfSection::SimPack => {
                self.sim_pack_count = trovepal_core::sim_pack::load_installed()
                    .ok()
                    .flatten()
                    .map(|p| p.scenes.len());
                self.stop_preview(cx);
            }
        }
        cx.notify();
    }

    fn render_top_bar(&self, p: &crate::theme::Palette, cx: &mut Context<Self>) -> gpui_kit::Div {
        let doc = self.doc.as_ref();
        let can_preview = doc.is_none() || self.movie.is_some();
        let archive_badge = self.archive.as_ref().and_then(|(path, _)| {
            path.file_name().map(|n| n.to_string_lossy().into_owned())
        });
        let seg = |id: &'static str, section: SwfSection, label: String, disabled: bool| {
            let active = self.section == section;
            div()
                .id(id)
                .px(px(12.))
                .py(px(3.))
                .rounded(px(4.))
                .text_size(px(12.))
                .whitespace_nowrap()
                .when(disabled, |el| el.opacity(0.45))
                .when(active, |el| {
                    el.bg(p.panel)
                        .text_color(p.ink)
                        .font_weight(crate::widgets::W600)
                })
                .when(!active, |el| {
                    el.text_color(p.ink3).when(!disabled, |el| {
                        el.cursor_pointer().hover(move |s| s.text_color(p.ink))
                    })
                })
                .when(!disabled, |el| {
                    el.on_click(cx.listener(move |this, _, w, cx| {
                        this.switch_section(section, w, cx);
                    }))
                })
                .child(label)
        };
        let has_files = doc.is_some_and(|d| !d.files.is_empty());
        let has_open_item = doc.is_some() || self.choices.is_some() || self.binary.is_some();
        h_flex()
            .flex_none()
            .w_full()
            .h(px(44.))
            .items_center()
            .gap_3()
            .px_4()
            .bg(p.panel)
            .border_b_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(120.))
                    .items_center()
                    .gap_2()
                    .when_some(doc, |el, d| {
                        el.child(
                            crate::widgets::button("open-swf")
                                .small()
                                .icon("folder")
                                .label(t("swf.open"))
                                .render(p)
                                .on_click(cx.listener(|this, _, w, cx| this.pick(None, false, w, cx))),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(crate::widgets::W600)
                                .text_color(p.ink)
                                .truncate()
                                .child(d.name.clone()),
                        )
                        .when_some(archive_badge, |el, badge| {
                            el.child(
                                div()
                                    .flex_none()
                                    .max_w(px(200.))
                                    .px_2()
                                    .py(px(1.))
                                    .rounded(p.radius_sm())
                                    .bg(p.panel2)
                                    .text_size(px(11.))
                                    .text_color(p.ink3)
                                    .truncate()
                                    .child(badge),
                            )
                        })
                    })
                    .when(doc.is_none(), |el| {
                        el.child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(crate::widgets::W600)
                                .text_color(p.ink)
                                .child(t("swf.title")),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(p.radius_sm())
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel2)
                    .child(seg("mode-preview", SwfSection::Preview, t("swf.live.modePreview"), !can_preview))
                    .child(seg("mode-source", SwfSection::Source, t("swf.live.modeSource"), false))
                    .child(seg("mode-sim-pack", SwfSection::SimPack, t("swf.tabSimPack"), false)),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(120.))
                    .justify_end()
                    .items_center()
                    .gap_2()
                    .when(self.section == SwfSection::Source && doc.is_some(), |el| {
                        el.child(
                            crate::widgets::button("write-back")
                                .small()
                                .label(t(if self.archive.is_some() {
                                    "swf.writeMod"
                                } else {
                                    "swf.writeBack"
                                }))
                                .disabled(!has_files || self.loading || self.exporting)
                                .render(p)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.pick(Some(Output::Project), true, w, cx)
                                })),
                        )
                        .child(
                            crate::widgets::button("open-export-modal")
                                .small()
                                .label(t("swf.exportMenu"))
                                .disabled(!has_files || self.loading || self.exporting)
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.export_modal = true;
                                    cx.notify();
                                })),
                        )
                    })
                    .when(has_open_item, |el| {
                        el.child(
                            crate::widgets::button("close-swf")
                                .small()
                                .quiet()
                                .icon("close")
                                .label(t("common.close"))
                                .render(p)
                                .on_click(cx.listener(|this, _, w, cx| this.reset(w, cx))),
                        )
                    }),
            )
    }

    fn render_sim_pack_page(
        &self,
        p: &crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let busy = self.recorder_busy;
        let has_pack = self.sim_pack_count.is_some();
        let pack_badge = match self.sim_pack_count {
            Some(n) => div()
                .flex_none()
                .px_2()
                .py(px(2.))
                .rounded(p.radius_sm())
                .bg(p.accent_soft)
                .text_size(px(11.5))
                .font_weight(crate::widgets::W600)
                .text_color(p.accent_text)
                .child(tf("swf.live.simPackLoaded", &[n.to_string()])),
            None => div()
                .flex_none()
                .px_2()
                .py(px(2.))
                .rounded(p.radius_sm())
                .bg(p.panel2)
                .text_size(px(11.5))
                .text_color(p.ink3)
                .child(t("swf.live.simPackEmpty")),
        };
        v_flex()
            .id("swf-sim-pack-page")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p_6()
            .items_center()
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(680.))
                    .gap_4()
                    .child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .p_5()
                            .rounded(p.radius())
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel)
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(crate::widgets::W600)
                                            .text_color(p.ink)
                                            .child(t("swf.live.sectionSimPack")),
                                    )
                                    .child(pack_badge),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .flex_wrap()
                                    .items_center()
                                    .child(
                                        crate::widgets::button("sim-page-import")
                                            .small()
                                            .primary()
                                            .disabled(busy)
                                            .label(t("swf.live.simPackImport"))
                                            .render(p)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.import_pack_dialog(cx)
                                            })),
                                    )
                                    .when(has_pack, |el| {
                                        el.child(
                                            crate::widgets::button("sim-page-export")
                                                .small()
                                                .disabled(busy)
                                                .label(t("swf.live.simPackExport"))
                                                .render(p)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.export_pack_dialog(cx)
                                                })),
                                        )
                                        .child(
                                            crate::widgets::button("sim-page-clear")
                                                .small()
                                                .quiet()
                                                .disabled(busy)
                                                .label(t("swf.live.simPackClear"))
                                                .render(p)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.clear_pack(cx)
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(Input::new(&self.sim_pack_url).small()),
                                    )
                                    .child(
                                        crate::widgets::button("sim-page-download")
                                            .small()
                                            .disabled(busy)
                                            .label(t(if busy {
                                                "swf.live.simPackDownloading"
                                            } else {
                                                "swf.live.simPackDownload"
                                            }))
                                            .render(p)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.download_pack_dialog(cx)
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap_3()
                            .p_5()
                            .rounded(p.radius())
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel)
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.ink)
                                    .child(t("swf.live.sectionRecorder")),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.ink3)
                                    .child(t("swf.simStepGuide")),
                            )
                            .child(Input::new(&self.sim_pack_anon).small())
                            .child(
                                h_flex()
                                    .gap_2()
                                    .flex_wrap()
                                    .items_center()
                                    .child(
                                        crate::widgets::button("landing-gen-recorder")
                                            .small()
                                            .disabled(busy)
                                            .label(t(if busy {
                                                "swf.live.genRecorderBusy"
                                            } else {
                                                "swf.live.genRecorderMod"
                                            }))
                                            .render(p)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.build_recorder_dialog(cx)
                                            })),
                                    )
                                    .child(
                                        crate::widgets::button("landing-cfg-to-json")
                                            .small()
                                            .disabled(busy)
                                            .label(t("swf.live.cfgToJson"))
                                            .render(p)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.convert_cfg_dialog(cx)
                                            })),
                                    ),
                            ),
                    )
                    .when(!self.status.is_empty(), |el| {
                        el.child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_2()
                                .rounded(p.radius_sm())
                                .border_1()
                                .border_color(p.line)
                                .bg(p.panel2)
                                .text_size(px(12.))
                                .text_color(p.ink2)
                                .child(div().flex_1().min_w_0().truncate().child(self.status.clone()))
                                .when_some(self.folder.clone(), |el, path| {
                                    el.child(
                                        crate::widgets::button("folder")
                                            .small()
                                            .quiet()
                                            .icon("folder")
                                            .label(t("swf.folder"))
                                            .render(p)
                                            .on_click(move |_, _, _| {
                                                let _ = std::process::Command::new("explorer.exe")
                                                    .arg(&path)
                                                    .spawn();
                                            }),
                                    )
                                }),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_export_modal(
        &self,
        p: &crate::theme::Palette,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let has_files = self.doc.as_ref().is_some_and(|d| !d.files.is_empty());
        let scripts = has_files && self.scripts;
        let export_item = |id: &'static str, label: String, mode: Output, disabled: bool| {
            crate::widgets::button(id)
                .small()
                .label(label)
                .disabled(disabled || self.exporting)
                .render(p)
                .on_click(cx.listener(move |this, _, w, cx| {
                    this.export_modal = false;
                    this.pick(Some(mode), false, w, cx);
                }))
        };
        crate::overlay::scrim(cx.theme())
            .id("swf-export-scrim")
            .on_click(cx.listener(|this, _, _, cx| {
                this.export_modal = false;
                cx.notify();
            }))
            .child(
                crate::overlay::panel(cx.theme(), 440.)
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.ink)
                                    .child(t("swf.exportTitle")),
                            )
                            .child(
                                crate::widgets::button("close-export-modal")
                                    .small()
                                    .quiet()
                                    .icon("close")
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_modal = false;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.ink3)
                                    .child(t("swf.exportSectionSource")),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .flex_wrap()
                                    .child(export_item(
                                        "one",
                                        t("swf.one"),
                                        Output::Source,
                                        self.selected.is_none() || self.loading,
                                    ))
                                    .child(export_item("all", t("swf.all"), Output::All, !has_files))
                                    .child(export_item(
                                        "project",
                                        t("swf.project"),
                                        Output::Project,
                                        !has_files,
                                    ))
                                    .child(export_item(
                                        "by-doabc",
                                        t("swf.byDoAbc"),
                                        Output::ByDoAbc,
                                        !has_files,
                                    )),
                            ),
                    )
                    .child(div().w_full().h(px(1.)).bg(p.line))
                    .child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.ink3)
                                    .child(t("swf.exportSectionFlash")),
                            )
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .flex_wrap()
                                    .child(export_item("fla", t("swf.fla"), Output::Fla(scripts), false))
                                    .child(export_item("xfl", t("swf.xfl"), Output::Xfl(scripts), false))
                                    .child(
                                        h_flex()
                                            .id("scripts")
                                            .flex_none()
                                            .items_center()
                                            .gap(px(6.))
                                            .h(px(26.))
                                            .px(px(8.))
                                            .rounded(p.radius_sm())
                                            .cursor_pointer()
                                            .when(!has_files, |el| el.opacity(0.45).cursor_default())
                                            .when(has_files, |el| {
                                                el.hover(move |s| s.bg(p.hover)).on_click(cx.listener(
                                                    |this, _, _, cx| {
                                                        this.scripts = !this.scripts;
                                                        cx.notify()
                                                    },
                                                ))
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .size(px(14.))
                                                    .rounded(px(4.))
                                                    .border_1()
                                                    .border_color(if scripts { p.accent } else { p.line2 })
                                                    .bg(if scripts { p.accent } else { p.input })
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .when(scripts, |el| {
                                                        el.child(
                                                            crate::widgets::icon("check", true, 10.)
                                                                .text_color(p.accent_ink),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(p.ink2)
                                                    .whitespace_nowrap()
                                                    .child(t("swf.scripts")),
                                            ),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(crate::theme::active_skin(), cx.theme().is_dark());
        let doc = self.doc.as_ref();
        let top_bar = self.render_top_bar(&p, cx);

        if self.section == SwfSection::SimPack {
            return v_flex()
                .size_full()
                .text_sm()
                .bg(p.bg)
                .text_color(p.ink)
                .child(top_bar)
                .child(self.render_sim_pack_page(&p, cx))
                .into_any_element();
        }

        // Empty landing workspace (single calm centered Open card).
        if doc.is_none() && self.choices.is_none() && self.binary.is_none() && !self.loading {
            return v_flex()
                .size_full()
                .text_sm()
                .bg(p.bg)
                .text_color(p.ink)
                .child(top_bar)
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .p_6()
                        .child(
                            v_flex()
                                .w_full()
                                .max_w(px(500.))
                                .items_center()
                                .gap_3()
                                .p_6()
                                .rounded(p.radius())
                                .border_1()
                                .border_color(p.line)
                                .bg(p.panel)
                                .child(
                                    div()
                                        .size(px(46.))
                                        .rounded(p.radius())
                                        .bg(p.accent_soft)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            crate::widgets::icon("folder", true, 22.)
                                                .text_color(p.accent_text),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(16.))
                                        .font_weight(crate::widgets::W600)
                                        .text_color(p.ink)
                                        .child(t("swf.empty")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(p.ink3)
                                        .child(t("swf.startSubtitle")),
                                )
                                .child(
                                    crate::widgets::button("open-swf")
                                        .primary()
                                        .icon("folder")
                                        .label(t("swf.open"))
                                        .render(&p)
                                        .on_click(
                                            cx.listener(|this, _, w, cx| this.pick(None, false, w, cx)),
                                        ),
                                ),
                        ),
                )
                .into_any_element();
        }

        // Multi-SWF TMOD entry picker.
        if let Some((archive_path, entries)) = self.choices.clone() {
            if doc.is_none() {
                let archive_name = archive_path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let q = self.search.read(cx).value().trim().to_ascii_lowercase();
                let filtered: Vec<_> = entries
                    .into_iter()
                    .filter(|e| q.is_empty() || e.path.to_ascii_lowercase().contains(&q))
                    .collect();
                let total_label = tf("swf.pickerCount", &[filtered.len().to_string()]);
                let mut list = v_flex()
                    .id("tmod-picker-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_2()
                    .gap_1();
                for entry in filtered {
                    let row_id = SharedString::from(format!("tmod-entry:{}", entry.path));
                    let path_clone = archive_path.clone();
                    let entry_clone = entry.clone();
                    let size_label = format!("{:.1} KiB", entry.length as f64 / 1024.0);
                    list = list.child(
                        h_flex()
                            .id(row_id)
                            .w_full()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded(p.radius_sm())
                            .cursor_pointer()
                            .hover(move |s| s.bg(p.hover))
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.request(path_clone.clone(), Some(entry_clone.clone()), w, cx);
                            }))
                            .child(
                                crate::widgets::icon("file", true, 14.)
                                    .flex_none()
                                    .text_color(p.accent_text),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(crate::widgets::MONO_FONT)
                                    .text_size(px(12.5))
                                    .text_color(p.ink)
                                    .truncate()
                                    .child(entry.path.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(crate::widgets::MONO_FONT)
                                    .text_size(px(11.5))
                                    .text_color(p.ink3)
                                    .child(size_label),
                            )
                            .child(
                                crate::widgets::icon("chevRight", true, 12.)
                                    .flex_none()
                                    .text_color(p.ink3),
                            ),
                    );
                }
                return v_flex()
                    .size_full()
                    .text_sm()
                    .bg(p.bg)
                    .text_color(p.ink)
                    .child(top_bar)
                    .child(
                        v_flex()
                            .flex_1()
                            .items_center()
                            .justify_center()
                            .p_6()
                            .child(
                                v_flex()
                                    .w_full()
                                    .max_w(px(640.))
                                    .max_h(relative(0.84))
                                    .rounded(p.radius())
                                    .border_1()
                                    .border_color(p.line)
                                    .bg(p.panel)
                                    .overflow_hidden()
                                    .child(
                                        h_flex()
                                            .flex_none()
                                            .w_full()
                                            .items_center()
                                            .gap_2()
                                            .px_4()
                                            .py_3()
                                            .bg(p.panel2)
                                            .border_b_1()
                                            .border_color(p.line)
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(13.5))
                                                    .font_weight(crate::widgets::W600)
                                                    .text_color(p.ink)
                                                    .truncate()
                                                    .child(archive_name),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_size(px(11.5))
                                                    .text_color(p.ink3)
                                                    .child(total_label),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_none()
                                            .w_full()
                                            .items_center()
                                            .gap_3()
                                            .px_3()
                                            .py_2()
                                            .border_b_1()
                                            .border_color(p.line)
                                            .child(div().flex_1().child(Input::new(&self.search).small()))
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_size(px(11.5))
                                                    .text_color(p.ink3)
                                                    .child(t("swf.pickerHint")),
                                            ),
                                    )
                                    .child(list),
                            ),
                    )
                    .into_any_element();
            }
        }

        let has_files = doc.is_some_and(|d| !d.files.is_empty());
        let previewing = self.section == SwfSection::Preview && self.inspector.is_some();
        let heading = if self.loading {
            t("common.loading")
        } else if let Some(label) = &self.binary {
            label.clone()
        } else if let Some(file) = &self.selected {
            file.path.clone()
        } else if let Some(asset) = &self.selected_asset {
            format!("{}/{}", asset.kind.folder(), asset.label())
        } else if let Some((_, label_key)) = self.selected_category {
            tf(
                "swf.galleryCount",
                &[t(label_key), self.gallery_items.len().to_string()],
            )
        } else if doc.is_some() {
            t(if has_files { "swf.select" } else { "swf.none" })
        } else {
            t("swf.empty")
        };

        let mut body = h_flex().items_stretch().flex_1().min_h_0();
        if doc.is_some() {
            body = body.child(
                v_flex()
                    .w(px(256.))
                    .flex_none()
                    .border_r_1()
                    .border_color(p.line)
                    .bg(p.panel)
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_none()
                            .p(px(8.))
                            .border_b_1()
                            .border_color(p.line)
                            .child(Input::new(&self.search).small()),
                    )
                    .child(
                        div().flex_1().min_h_0().p(px(4.)).child(
                            tree(&self.tree, move |_, entry, selected, _, _| {
                                let item = entry.item();
                                let is_folder = entry.is_folder();
                                let is_expanded = entry.is_expanded();
                                let is_as = !is_folder
                                    && item.label.to_ascii_lowercase().ends_with(".as");
                                let indent = px(entry.depth() as f32 * 14.
                                    + if is_folder { 0. } else { 15. });
                                ListItem::new(item.id.clone()).selected(selected).child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap(px(5.))
                                        .pl(indent)
                                        .when(is_folder, |el| {
                                            el.child(
                                                crate::widgets::icon(
                                                    if is_expanded { "chevDown" } else { "chevRight" },
                                                    true,
                                                    10.,
                                                )
                                                .flex_none()
                                                .text_color(p.ink3),
                                            )
                                            .child(
                                                crate::widgets::icon("folder", true, 13.)
                                                    .flex_none()
                                                    .text_color(if is_expanded {
                                                        p.accent_text
                                                    } else {
                                                        p.ink3
                                                    }),
                                            )
                                        })
                                        .when(!is_folder && is_as, |el| {
                                            el.child(
                                                gpui_kit::img("as-file.png")
                                                    .size(px(14.))
                                                    .flex_none(),
                                            )
                                        })
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_size(px(12.5))
                                                .truncate()
                                                .child(item.label.clone()),
                                        ),
                                )
                            })
                            .size_full(),
                        ),
                    ),
            );
        }

        body = body.child(
            v_flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .bg(p.panel)
                .overflow_hidden()
                .child(
                    h_flex()
                        .flex_none()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .px_3()
                        .py(px(6.))
                        .border_b_1()
                        .border_color(p.line)
                        .bg(p.panel2)
                        .when(self.selected.is_some(), |el| {
                            el.child(gpui_kit::img("as-file.png").size(px(14.)).flex_none())
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(crate::widgets::MONO_FONT)
                                .text_size(px(12.))
                                .text_color(
                                    if self.selected.is_some()
                                        || self.selected_asset.is_some()
                                        || self.selected_category.is_some()
                                    {
                                        p.ink
                                    } else {
                                        p.ink3
                                    },
                                )
                                .truncate()
                                .child(heading),
                        ),
                )
                .when_some(self.selected_category, |el, (kind, _)| {
                    let is_visual = matches!(
                        kind,
                        AssetKind::Image | AssetKind::Shape | AssetKind::Sprite
                    );
                    let card_h = if is_visual {
                        GAL_VISUAL_CARD_H
                    } else {
                        GAL_TEXT_CARD_H
                    };
                    let row_h = card_h + GAL_GAP;
                    // Estimate gallery content width (viewport minus sidebar, tree, and paddings).
                    let avail_w = (f32::from(window.viewport_size().width) - 560.).max(GAL_CARD_W);
                    let cols =
                        (((avail_w + GAL_GAP) / (GAL_CARD_W + GAL_GAP)).floor() as usize).max(1);
                    let row_count = self.gallery_items.len().div_ceil(cols);
                    let row_sizes = Rc::new(vec![size(px(avail_w), px(row_h)); row_count]);
                    let scroll = self.gallery_scroll.clone();
                    el.child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .px(px(GAL_PAD))
                            .pt(px(GAL_PAD))
                            .child(
                                v_virtual_list(
                                    cx.entity(),
                                    "swf-gallery-scroll",
                                    row_sizes,
                                    move |this, visible_range, _window, cx| {
                                        visible_range
                                            .map(|row_ix| {
                                                let start = row_ix * cols;
                                                let end =
                                                    (start + cols).min(this.gallery_items.len());
                                                let cards = (start..end).filter_map(|ix| {
                                                    let item = this.gallery_items.get(ix)?;
                                                    let asset = item.asset.clone();
                                                    let preview = item.preview.clone();
                                                    let subtitle = if let Some(pv) = &preview {
                                                        format!(
                                                            "{} × {} · {}",
                                                            pv.width,
                                                            pv.height,
                                                            pv.ext
                                                                .trim_start_matches('.')
                                                                .to_uppercase()
                                                        )
                                                    } else {
                                                        format!(
                                                            "{:.1} KiB",
                                                            item.asset.byte_len as f64 / 1024.0
                                                        )
                                                    };
                                                    Some(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "gal-{ix}-{}",
                                                                asset.id
                                                            )))
                                                            .w(px(GAL_CARD_W))
                                                            .h(px(card_h))
                                                            .flex_none()
                                                            .rounded(p.radius_sm())
                                                            .border_1()
                                                            .border_color(p.line)
                                                            .bg(p.panel)
                                                            .overflow_hidden()
                                                            .cursor_pointer()
                                                            .hover(move |s| {
                                                                s.border_color(p.accent).bg(p.hover)
                                                            })
                                                            .on_click(cx.listener(
                                                                move |this, _, w, cx| {
                                                                    this.select_asset(
                                                                        asset.clone(),
                                                                        w,
                                                                        cx,
                                                                    );
                                                                },
                                                            ))
                                                            .child(
                                                                v_flex()
                                                                    .w_full()
                                                                    .h_full()
                                                                    .when(is_visual, |el| {
                                                                        el.child(
                                                                            div()
                                                                                .w_full()
                                                                                .h(px(108.))
                                                                                .flex_none()
                                                                                .bg(p.bg2)
                                                                                .border_b_1()
                                                                                .border_color(
                                                                                    p.line,
                                                                                )
                                                                                .flex()
                                                                                .items_center()
                                                                                .justify_center()
                                                                                .p(px(8.))
                                                                                .when_some(
                                                                                    preview
                                                                                        .as_ref(),
                                                                                    |el, pv| {
                                                                                        el.child(
                                                                                            pv.image
                                                                                                .clone()
                                                                                                .into_img()
                                                                                                .max_w_full()
                                                                                                .max_h_full()
                                                                                                .object_fit(
                                                                                                    gpui_kit::ObjectFit::Contain,
                                                                                                ),
                                                                                        )
                                                                                    },
                                                                                )
                                                                                .when(
                                                                                    preview
                                                                                        .is_none(),
                                                                                    |el| {
                                                                                        el.child(
                                                                                            div()
                                                                                                .text_size(px(11.))
                                                                                                .text_color(p.ink3)
                                                                                                .child("…"),
                                                                                        )
                                                                                    },
                                                                                ),
                                                                        )
                                                                    })
                                                                    .child(
                                                                        v_flex()
                                                                            .flex_1()
                                                                            .min_h_0()
                                                                            .px(px(8.))
                                                                            .py(px(6.))
                                                                            .gap(px(2.))
                                                                            .justify_center()
                                                                            .child(
                                                                                div()
                                                                                    .font_family(
                                                                                        crate::widgets::MONO_FONT,
                                                                                    )
                                                                                    .text_size(px(11.5))
                                                                                    .text_color(p.ink)
                                                                                    .truncate()
                                                                                    .child(
                                                                                        item.label
                                                                                            .clone(),
                                                                                    ),
                                                                            )
                                                                            .child(
                                                                                div()
                                                                                    .font_family(
                                                                                        crate::widgets::MONO_FONT,
                                                                                    )
                                                                                    .text_size(px(10.5))
                                                                                    .text_color(
                                                                                        p.ink3,
                                                                                    )
                                                                                    .truncate()
                                                                                    .child(subtitle),
                                                                            ),
                                                                    ),
                                                            ),
                                                    )
                                                });
                                                h_flex()
                                                    .w_full()
                                                    .h(px(row_h))
                                                    .items_start()
                                                    .gap(px(GAL_GAP))
                                                    .pb(px(GAL_GAP))
                                                    .children(cards)
                                            })
                                            .collect::<Vec<_>>()
                                    },
                                )
                                .track_scroll(&scroll),
                            ),
                    )
                })
                .when_some(self.image_preview.as_ref(), |el, preview| {
                    let (idx_label, prev_asset, next_asset) = match &self.selected_asset_nav {
                        Some((cur_i, total, prev, next)) => (
                            format!("{cur_i} / {total} · "),
                            prev.clone(),
                            next.clone(),
                        ),
                        None => (String::new(), None, None),
                    };
                    let has_prev = prev_asset.is_some();
                    let has_next = next_asset.is_some();
                    el.child(
                        v_flex()
                            .flex_1()
                            .min_h_0()
                            .p(px(16.))
                            .gap(px(12.))
                            .items_center()
                            .justify_center()
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(
                                        crate::widgets::button("swf-prev-asset")
                                            .small()
                                            .quiet()
                                            .icon("chevLeft")
                                            .disabled(!has_prev)
                                            .render(&p)
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                if let Some(a) = prev_asset.clone() {
                                                    this.select_asset(a, w, cx);
                                                }
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(p.radius_sm())
                                            .border_1()
                                            .border_color(p.line)
                                            .bg(p.bg2)
                                            .p(px(12.))
                                            .child(
                                                preview
                                                    .image
                                                    .clone()
                                                    .into_img()
                                                    .max_w_full()
                                                    .max_h_full()
                                                    .object_fit(gpui_kit::ObjectFit::Contain),
                                            ),
                                    )
                                    .child(
                                        crate::widgets::button("swf-next-asset")
                                            .small()
                                            .quiet()
                                            .icon("chevRight")
                                            .disabled(!has_next)
                                            .render(&p)
                                            .on_click(cx.listener(move |this, _, w, cx| {
                                                if let Some(a) = next_asset.clone() {
                                                    this.select_asset(a, w, cx);
                                                }
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .font_family(crate::widgets::MONO_FONT)
                                    .text_size(px(11.5))
                                    .text_color(p.ink2)
                                    .child(format!(
                                        "{idx_label}{} × {} · {} · {} · {:.1} KiB",
                                        preview.width,
                                        preview.height,
                                        preview.ext.trim_start_matches('.').to_uppercase(),
                                        if preview.has_alpha { "RGBA" } else { "RGB" },
                                        preview.byte_len as f64 / 1024.0
                                    )),
                            ),
                    )
                })
                .when(
                    self.image_preview.is_none()
                        && (self.selected.is_some()
                            || self.selected_asset.is_some()
                            || self.binary.is_some()),
                    |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .child(Editor::new(&self.editor).readonly(true).h_full()),
                        )
                    },
                ),
        );

        let footer = h_flex()
            .flex_none()
            .w_full()
            .h(px(30.))
            .items_center()
            .gap_3()
            .px_3()
            .border_t_1()
            .border_color(p.line)
            .bg(p.panel)
            .text_size(px(11.5))
            .text_color(p.ink3)
            .child(
                div()
                    .font_family(crate::widgets::MONO_FONT)
                    .text_color(p.ink2)
                    .child(doc.map(|d| d.info().to_owned()).unwrap_or_default()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(if self.exporting {
                        t("swf.exporting")
                    } else if self.doc.is_some() && self.movie.is_none() && self.status.is_empty() {
                        t("swf.live.blocked")
                    } else {
                        self.status.clone()
                    }),
            )
            .when_some(self.folder.clone(), |el, path| {
                el.child(
                    crate::widgets::button("folder")
                        .small()
                        .quiet()
                        .icon("folder")
                        .label(t("swf.folder"))
                        .render(&p)
                        .on_click(move |_, _, _| {
                            let _ = std::process::Command::new("explorer.exe")
                                .arg(&path)
                                .spawn();
                        }),
                )
            });

        v_flex()
            .relative()
            .size_full()
            .text_sm()
            .bg(p.bg)
            .text_color(p.ink)
            .child(top_bar)
            .map(|el| match &self.inspector {
                Some(panel) if previewing => {
                    el.child(div().flex_1().min_h_0().w_full().child(panel.clone()))
                }
                _ => el.child(body),
            })
            .when(!previewing && !self.diagnostics.is_empty(), |el| {
                el.child(crate::widgets::with_tip(
                    div()
                        .px_3()
                        .py(px(4.))
                        .border_t_1()
                        .border_color(p.line)
                        .bg(p.panel2)
                        .text_size(px(11.5))
                        .text_color(p.warn)
                        .truncate()
                        .child(format!(
                            "{} · {}",
                            t("swf.diagnostics"),
                            self.diagnostics.trim()
                        ))
                        .id("diagnostic"),
                    self.diagnostics.clone(),
                ))
            })
            .when(!previewing, |el| el.child(footer))
            .when(self.export_modal && doc.is_some(), |el| {
                el.child(self.render_export_modal(&p, cx))
            })
            .into_any_element()
    }
}

fn should_auto_start(
    ticket_matches: bool,
    page_visible: bool,
    has_doc: bool,
    has_movie: bool,
    has_inspector: bool,
) -> bool {
    ticket_matches && page_visible && has_doc && has_movie && !has_inspector
}

#[cfg(test)]
mod tests {
    use super::{load, matches_query, tmod, Engine, Opened};

    #[test]
    #[ignore = "set SWF_MOD_COPIES to a directory of modified TMOD copies and SWF_FIXTURES to original movies"]
    fn preview_checks_archive_content() {
        use std::{env, fs, path::PathBuf};
        let dir = PathBuf::from(env::var_os("SWF_MOD_COPIES").unwrap());
        let mut checked = 0;
        for item in fs::read_dir(dir).unwrap() {
            let path = item.unwrap().path();
            if path.extension().is_none_or(|ext| ext != "tmod") {
                continue;
            }
            for entry in tmod::read_header(&path).unwrap().files {
                if !entry.path.ends_with(".swf") { continue; }
                let bytes = tmod::swf_bytes(&path, &entry).unwrap();
                assert!(iggy_preview::embedded::identify(&bytes).is_none());
                if let Some(dir)=env::var_os("SWF_MOD_OUTPUT"){
                    let file=PathBuf::from(dir).join(format!("sample-{checked}.swf"));
                    fs::File::create_new(file).and_then(|mut f|std::io::Write::write_all(&mut f,&bytes)).unwrap();
                }
                assert!(matches!(load(path.clone(), Some(entry.clone()), Engine::Fd),
                    Ok(Opened::Movie(_, Some(_), Some(_)))), "{}", entry.path);
                println!("sandbox sample {checked} {} ({} bytes)", entry.path, bytes.len());
                checked += 1;
            }
        }
        assert!(checked > 0);
        let root = PathBuf::from(env::var_os("SWF_FIXTURES").unwrap());
        for name in ["chat", "gems", "armorhud", "compass", "playerhud", "shortcuttray"] {
            let mut bytes = fs::read(root.join(format!("{name}.swf"))).unwrap();
            assert!(iggy_preview::embedded::identify(&bytes).is_some());
            bytes[8] ^= 1;
            assert!(iggy_preview::embedded::identify(&bytes).is_none());
        }
    }

    #[test]
    #[ignore = "set SWF_LOADER_FIXTURES to FFDec testdata/as3_loader/bin"]
    fn distinguish_binary_resource_from_loader_movies() {
        let dir = std::path::PathBuf::from(std::env::var_os("SWF_LOADER_FIXTURES").unwrap());
        let open = |file: &str| load(dir.join(file), None, Engine::Fd).unwrap();
        let Opened::Binary(label, text) = open("inside_xored.swf") else {
            panic!("expected binary preview");
        };
        assert!(label.contains("27330 B"));
        assert!(text.starts_with("00000000  02 16 12"));
        assert!(text.contains("00000ff0  "));
        for file in ["inside.swf", "as3_loader.swf"] {
            assert!(matches!(open(file), Opened::Movie(_, _, _)));
        }
    }

    #[test]
    fn auto_start_guards_stale_hidden_and_ineligible_loads() {
        use super::should_auto_start;
        assert!(should_auto_start(true, true, true, true, false));
        assert!(!should_auto_start(false, true, true, true, false));
        assert!(!should_auto_start(true, false, true, true, false));
        assert!(!should_auto_start(true, true, false, true, false));
        assert!(!should_auto_start(true, true, true, false, false));
        assert!(!should_auto_start(true, true, true, true, true));
    }

    #[test]
    fn package_and_class_search() {
        assert!(matches_query("_kiwi/UI/Chat.as", "_kiwi.ui.chat"));
        assert!(matches_query("_kiwi/UI/Chat.as", "chat.as"));
        assert!(!matches_query("_kiwi/UI/Chat.as", "chat2"));
    }

    #[test]
    #[ignore = "requires SWF_TMOD, SWF_REPLACEMENT and SWF_OUT"]
    fn round_trip_real_archive() {
        use std::{env, fs, path::PathBuf};
        let path = PathBuf::from(env::var_os("SWF_TMOD").unwrap());
        let output = PathBuf::from(env::var_os("SWF_OUT").unwrap()).join("roundtrip.tmod");
        let replacement = fs::read(env::var_os("SWF_REPLACEMENT").unwrap()).unwrap();
        let Opened::Movie(_, Some((source, entry)), _) = load(path, None, Engine::Fd).unwrap() else {
            panic!("expected an archive containing one SWF");
        };
        let original = tmod::swf_bytes(&source, &entry).unwrap();
        assert_ne!(original, replacement);
        let bytes = tmod::replace_swf(&source, &entry, &original, &replacement).unwrap();
        fs::OpenOptions::new().create_new(true).write(true).open(&output)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &bytes)).unwrap();
        let Opened::Movie(_, Some((_, updated)), _) = load(output.clone(), None, Engine::Fd).unwrap() else {
            panic!("cannot reopen archive");
        };
        assert_eq!(updated.path, entry.path);
        assert_eq!(tmod::swf_bytes(&output, &updated).unwrap(), replacement);
        assert_eq!(tmod::swf_bytes(&source, &entry).unwrap(), original);
    }

    #[test]
    #[ignore = "requires SWF_FIXTURES, SWF_OUT, SWF_ANIMATE and Python"]
    fn edit_friends_list_inside_archive() {
        use std::{env, fs, path::PathBuf};
        let work = PathBuf::from(env::var_os("SWF_OUT").unwrap()).join("friends");
        fs::create_dir(&work).unwrap();
        let source = work.join("original.tmod");
        let fixture = PathBuf::from(env::var_os("SWF_FIXTURES").unwrap()).join("friendslist.swf");
        let original = fs::read(fixture).unwrap();
        let blob = tmod::build(&tmod::BuildInput {
            name: "Friends".into(),
            files: vec![
                tmod::BuildFile { trove_path: "ui/friendslist.swf".into(), data: original.clone() },
                tmod::BuildFile { trove_path: "ui/other.bin".into(), data: vec![13; 33000] },
            ],
            ..Default::default()
        }).unwrap();
        fs::write(&source, &blob).unwrap();
        let Opened::Movie(doc, Some((path, entry)), _) = load(source.clone(), None, Engine::Fd).unwrap() else {
            panic!("missing archive source");
        };
        let root = doc.export(&work, super::Output::ByDoAbc, None).unwrap();
        let unit = root.join("doabc/000261/src/FriendsList_fla/ButtonLegend_31.as");
        let text = fs::read_to_string(&unit).unwrap();
        fs::write(&unit, text.replace("super();", "super(); this.alpha = 0.5;")).unwrap();
        let rebuilt = doc.write_back_tmod(&unit, None, |old, new| {
            tmod::replace_swf(&path, &entry, old, new)
        }).unwrap();
        assert_eq!(fs::read(source).unwrap(), blob);
        let Opened::Movie(_, Some((_, updated)), _) = load(rebuilt.clone(), None, Engine::Fd).unwrap() else {
            panic!("missing rebuilt archive");
        };
        let movie = tmod::swf_bytes(&rebuilt, &updated).unwrap();
        assert_ne!(movie, original);
        assert_eq!(movie, fs::read(doc.write_back(&unit, None).unwrap()).unwrap());
    }

    #[test]
    fn multiple_tmod_entries_and_stale_selection() {
        let path = std::env::temp_dir().join(format!("trovepal-swf-{}.tmod", std::process::id()));
        let payload = |value: u8| {
            tmod::build(&tmod::BuildInput {
                name: "SWF".into(),
                files: ["ui/a.swf", "ui/b.swf", "ui/readme.txt"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| tmod::BuildFile {
                        trove_path: p.into(),
                        data: vec![value + i as u8; 1025],
                    })
                    .collect(),
                ..Default::default()
            })
            .unwrap()
        };
        std::fs::write(&path, payload(3)).unwrap();
        let Opened::Choose(_, entries) = load(path.clone(), None, Engine::Fd).unwrap() else {
            panic!("missing picker")
        };
        assert_eq!(entries.len(), 2);
        let b = entries.iter().find(|f| f.path.ends_with("b.swf")).unwrap();
        assert_eq!(tmod::swf_bytes(&path, b).unwrap(), vec![4; 1025]);
        for size in [8, 32769] {
            let data = vec![9; size];
            let blob = tmod::replace_swf(&path, b, &vec![4; 1025], &data).unwrap();
            let h = tmod::parse_header(&blob).unwrap();
            let payload = tmod::decompress_data(&blob[h.header_size as usize..]).unwrap();
            for (i, file) in h.files.iter().enumerate() {
                let want = if i == 1 { data.clone() } else { vec![3 + i as u8; 1025] };
                assert_eq!(&payload[file.offset as usize..][..file.length as usize], want);
            }
        }
        assert!(tmod::replace_swf(&path, b, b"stale", b"change").is_err());
        std::fs::write(&path, payload(7)).unwrap();
        assert!(tmod::swf_bytes(&path, b).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
