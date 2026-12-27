//! SWF tools. The document stays alive when navigating between pages.
use crate::ini_highlighter::{IniColors, IniHighlighter};
use gpui_kit::base::input::EditorState;
use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{
    input::{Editor, Input, InputEvent, InputState},
    list::ListItem,
    scroll::ScrollableElement as _,
    tree::{tree, TreeItem, TreeState},
    ActiveTheme as _, Sizable as _,
};
use gpui_kit::{prelude::FluentBuilder as _, *};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Arc,
};
use trovepal_core::{i18n::{t, tf}, tmod};
use trovepal_swf::{AssetInfo, AssetKind, AssetPreview, Document, Engine, Output, Preview, Source};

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
enum Opened {
    Movie(Document),
    Choose(PathBuf, Vec<tmod::FileInfo>),
}
fn load(path: PathBuf, entry: Option<tmod::FileInfo>, engine: Engine) -> Result<Opened, String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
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
    Document::open(name, bytes, engine).map(Opened::Movie)
}

fn asset_key(a: &AssetInfo) -> String {
    format!("asset:{}:{}", a.tag, a.id)
}

#[derive(Clone)]
struct ImagePreview {
    width: u32,
    height: u32,
    ext: &'static str,
    has_alpha: bool,
    byte_len: usize,
    image: Arc<gpui_kit::Image>,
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

pub struct Workspace {
    doc: Option<Arc<Document>>,
    choices: Option<(PathBuf, Vec<tmod::FileInfo>)>,
    tree: Entity<TreeState>,
    search: Entity<InputState>,
    editor: Entity<EditorState>,
    selected: Option<Source>,
    selected_asset: Option<AssetInfo>,
    selected_category: Option<(AssetKind, &'static str)>,
    last_tree_id: Option<SharedString>,
    gallery_items: Vec<GalleryItem>,
    image_preview: Option<ImagePreview>,
    cache: VecDeque<(Source, Arc<Preview>)>,
    asset_cache: VecDeque<(AssetInfo, CachedAsset)>,
    revision: u64,
    loading: bool,
    exporting: bool,
    scripts: bool,
    status: String,
    diagnostics: String,
    folder: Option<PathBuf>,
    _subscriptions: Vec<Subscription>,
}
impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t("swf.search")));
        let tree = cx.new(|cx| TreeState::new(cx));
        let editor = Self::source_editor("", window, cx);
        let subs = vec![
            cx.subscribe(&search, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refresh(cx)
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
                } else if let Some(doc) = &this.doc {
                    if let Some(cat) = category_from_id(id.as_ref()) {
                        if this.selected_category != Some(cat) || this.selected_asset.is_some() {
                            this.select_category(cat.0, cat.1, window, cx)
                        }
                    } else if let Some(file) =
                        doc.files.iter().find(|f| key(f) == id.as_ref()).cloned()
                    {
                        if this.selected.as_ref() != Some(&file) {
                            this.select(file, window, cx)
                        }
                    } else if let Some(asset) = doc
                        .assets
                        .iter()
                        .find(|a| asset_key(a) == id.as_ref())
                        .cloned()
                    {
                        if this.selected_asset.as_ref() != Some(&asset) {
                            this.select_asset(asset, window, cx)
                        }
                    }
                }
            }),
        ];
        Self {
            doc: None,
            choices: None,
            tree,
            search,
            editor,
            selected: None,
            selected_asset: None,
            selected_category: None,
            last_tree_id: None,
            gallery_items: Vec::new(),
            image_preview: None,
            cache: VecDeque::new(),
            asset_cache: VecDeque::new(),
            revision: 0,
            loading: false,
            exporting: false,
            scripts: true,
            status: String::new(),
            diagnostics: String::new(),
            folder: None,
            _subscriptions: subs,
        }
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let q = self.search.read(cx).value().trim().to_lowercase();
        let items: Vec<TreeItem> = if let Some((_, files)) = &self.choices {
            let mut root = Folder::default();
            for (i, file) in files.iter().enumerate() {
                if file.path.to_lowercase().contains(&q) {
                    root.files
                        .push(TreeItem::new(i.to_string(), file.path.clone()))
                }
            }
            root.items("")
        } else if let Some(doc) = &self.doc {
            let mut cats: Vec<TreeItem> = Vec::new();
            let auto_expand = !q.is_empty();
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
                let mut children = Vec::new();
                for asset in doc.assets.iter().filter(|a| a.kind == kind) {
                    let item_label = asset.label();
                    if !q.is_empty()
                        && !label.to_lowercase().contains(q.as_str())
                        && !matches_query(&item_label, &q)
                    {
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
            let mut scripts = Folder::default();
            for file in &doc.files {
                if !q.is_empty()
                    && !scripts_label.to_lowercase().contains(q.as_str())
                    && !matches_query(&file.path, &q)
                {
                    continue;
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
            let mut state = EditorState::new(window, cx)
                .default_value(text.replace("\r\n", "\n"))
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
    fn reset(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.revision += 1;
        self.loading = false;
        self.doc = None;
        self.selected = None;
        self.selected_asset = None;
        self.selected_category = None;
        self.last_tree_id = None;
        self.gallery_items.clear();
        self.image_preview = None;
        self.choices = None;
        self.cache.clear();
        self.asset_cache.clear();
        self.diagnostics.clear();
        self.status.clear();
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
            this.update_in(cx, |this, _, cx| {
                if ticket != this.revision {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(Opened::Choose(p, list)) => this.choices = Some((p, list)),
                    Ok(Opened::Movie(doc)) => {
                        this.diagnostics = doc.warnings.join("\n");
                        this.doc = Some(Arc::new(doc))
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
        self.selected_category = None;
        self.last_tree_id = None;
        self.gallery_items.clear();
        self.image_preview = None;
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
                    .spawn(async move { guard(|| doc.preview(&file).map(Arc::new)) })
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
        self.selected_category = Some((kind, label));
        self.image_preview = None;
        self.status.clear();

        let assets: Vec<AssetInfo> = doc
            .assets
            .iter()
            .filter(|a| a.kind == kind)
            .cloned()
            .collect();
        let mut to_decode = Vec::new();
        let is_visual = matches!(kind, AssetKind::Image | AssetKind::Shape | AssetKind::Sprite);
        self.gallery_items = assets
            .into_iter()
            .enumerate()
            .map(|(ix, asset)| {
                let preview = if is_visual {
                    match self
                        .asset_cache
                        .iter()
                        .find(|(a, _)| a == &asset)
                        .map(|(_, c)| c)
                    {
                        Some(CachedAsset::Image(p)) => Some(p.clone()),
                        _ => {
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
        self.loading = !to_decode.is_empty();
        cx.notify();

        if to_decode.is_empty() {
            return;
        }
        cx.spawn_in(w, async move |this, cx| {
            for (ix, asset) in to_decode {
                let doc = doc.clone();
                let asset_for_bg = asset.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move { guard(|| doc.preview_asset(&asset_for_bg)) })
                    .await;
                let keep_going = this
                    .update_in(cx, |this, _, cx| {
                        if this.revision != ticket {
                            return false;
                        }
                        if let Ok(AssetPreview::Image {
                            width,
                            height,
                            ext,
                            has_alpha,
                            bytes,
                            byte_len,
                        }) = res
                        {
                            let format = match ext {
                                ".jpg" => gpui_kit::ImageFormat::Jpeg,
                                ".gif" => gpui_kit::ImageFormat::Gif,
                                ".svg" => gpui_kit::ImageFormat::Svg,
                                _ => gpui_kit::ImageFormat::Png,
                            };
                            let image = Arc::new(gpui_kit::Image::from_bytes(format, bytes));
                            let preview = ImagePreview {
                                width,
                                height,
                                ext,
                                has_alpha,
                                byte_len,
                                image,
                            };
                            if let Some(item) = this.gallery_items.get_mut(ix) {
                                item.preview = Some(preview.clone());
                            }
                            this.asset_cache
                                .push_back((asset, CachedAsset::Image(preview)));
                            while this.asset_cache.len() > 64 {
                                this.asset_cache.pop_front();
                            }
                            cx.notify();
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
        self.selected_category = None;
        self.gallery_items.clear();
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
                    self.image_preview = Some(preview.clone());
                }
                CachedAsset::Text(text) => {
                    self.image_preview = None;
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
                        let format = match ext {
                            ".jpg" => gpui_kit::ImageFormat::Jpeg,
                            ".gif" => gpui_kit::ImageFormat::Gif,
                            ".svg" => gpui_kit::ImageFormat::Svg,
                            _ => gpui_kit::ImageFormat::Png,
                        };
                        let image = Arc::new(gpui_kit::Image::from_bytes(format, bytes));
                        let preview = ImagePreview {
                            width,
                            height,
                            ext,
                            has_alpha,
                            byte_len,
                            image,
                        };
                        this.image_preview = Some(preview.clone());
                        if let Some(a) = this.selected_asset.clone() {
                            this.asset_cache
                                .push_back((a, CachedAsset::Image(preview)));
                        }
                    }
                    Ok(AssetPreview::Text { text }) => {
                        this.image_preview = None;
                        this.set_text(&text, w, cx);
                        if let Some(a) = this.selected_asset.clone() {
                            this.asset_cache.push_back((a, CachedAsset::Text(text)));
                        }
                    }
                    Err(e) => {
                        this.image_preview = None;
                        this.status = e;
                    }
                }
                while this.asset_cache.len() > 48 {
                    this.asset_cache.pop_front();
                }
                cx.notify()
            })
            .ok();
        })
        .detach()
    }
    fn pick(&mut self, output: Option<Output>, w: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: output.is_none(),
            directories: output.is_some(),
            multiple: false,
            prompt: Some(
                t(if output.is_some() {
                    "swf.dest"
                } else {
                    "swf.open"
                })
                .into(),
            ),
        });
        let doc = self.doc.clone();
        let selected = self.selected.clone();
        cx.spawn_in(w, async move |this, cx| {
            let Ok(Ok(Some(mut paths))) = prompt.await else {
                return;
            };
            let Some(path) = paths.pop() else { return };
            if let Some(mode) = output {
                let Some(doc) = doc else { return };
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
                    .spawn(async move { guard(|| doc.export(&path, mode, selected.as_ref())) })
                    .await;
                this.update(cx, |this, cx| {
                    this.exporting = false;
                    match result {
                        Ok(dir) => {
                            this.status = dir.display().to_string();
                            this.folder = Some(dir)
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

impl Render for Workspace {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(crate::theme::Skin::Refined, theme.is_dark());
        let doc = self.doc.as_ref();
        let has_files = doc.is_some_and(|d| !d.files.is_empty());
        let scripts = has_files && self.scripts;
        let export = |id: &'static str, label: String, mode: Output, disabled: bool| {
            crate::widgets::button(id)
                .small()
                .label(label)
                .disabled(disabled || self.exporting)
                .render(&p)
                .on_click(cx.listener(move |this, _, w, cx| this.pick(Some(mode), w, cx)))
        };
        let heading = if self.loading {
            t("common.loading")
        } else if self.choices.is_some() {
            t("swf.choose")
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

        let mut header_row = h_flex()
            .flex_none()
            .w_full()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .child(
                crate::widgets::button("open-swf")
                    .small()
                    .primary()
                    .icon("folder")
                    .label(t("swf.open"))
                    .render(&p)
                    .on_click(cx.listener(|this, _, w, cx| this.pick(None, w, cx))),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(p.accent.opacity(0.32))
                    .bg(p.accent_soft)
                    .text_size(px(10.5))
                    .font_weight(crate::widgets::W600)
                    .text_color(p.accent_text)
                    .child(t("swf.beta")),
            );
        let mut actions_row: Option<gpui_kit::Div> = None;
        if let Some(d) = doc {
            header_row = header_row
                .child(
                    div()
                        .flex_1()
                        .min_w(px(120.))
                        .text_size(px(13.))
                        .font_weight(crate::widgets::W600)
                        .text_color(p.ink)
                        .truncate()
                        .child(d.name.clone()),
                )
                .child(
                    crate::widgets::button("close-swf")
                        .small()
                        .quiet()
                        .icon("close")
                        .label(t("common.close"))
                        .render(&p)
                        .on_click(cx.listener(|this, _, w, cx| this.reset(w, cx))),
                );

            actions_row = Some(
                h_flex()
                    .flex_none()
                    .w_full()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(p.line)
                    .bg(p.panel2)
                    .child(export(
                        "one",
                        t("swf.one"),
                        Output::Source,
                        self.selected.is_none() || self.loading,
                    ))
                    .child(export("all", t("swf.all"), Output::All, !has_files))
                    .child(export("by-doabc", t("swf.byDoAbc"), Output::ByDoAbc, !has_files))
                    .child(div().w(px(1.)).h(px(16.)).bg(p.line))
                    .child(
                        h_flex()
                            .id("scripts")
                            .flex_none()
                            .items_center()
                            .gap(px(6.))
                            .h(px(28.))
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
                    )
                    .child(export("fla", t("swf.fla"), Output::Fla(scripts), false))
                    .child(export("xfl", t("swf.xfl"), Output::Xfl(scripts), false)),
            );
        }

        let mut toolbar = v_flex()
            .flex_none()
            .w_full()
            .rounded(p.radius())
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .overflow_hidden()
            .child(header_row);
        if let Some(row) = actions_row {
            toolbar = toolbar.child(row);
        }

        let mut body = h_flex().items_stretch().flex_1().min_h_0().gap(px(10.));
        if doc.is_some() || self.choices.is_some() {
            body = body.child(
                v_flex()
                    .w(px(256.))
                    .flex_none()
                    .rounded(p.radius())
                    .border_1()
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
                        .gap(px(6.))
                        .px(px(12.))
                        .py(px(8.))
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
                .when(self.selected_category.is_some(), |el| {
                    let cards: Vec<_> = self
                        .gallery_items
                        .iter()
                        .enumerate()
                        .map(|(ix, item)| {
                            let asset = item.asset.clone();
                            let preview = item.preview.clone();
                            let is_visual = matches!(
                                asset.kind,
                                AssetKind::Image | AssetKind::Shape | AssetKind::Sprite
                            );
                            div()
                                .id(SharedString::from(format!("gal-{ix}-{}", asset.id)))
                                .w(px(164.))
                                .flex_none()
                                .rounded(p.radius_sm())
                                .border_1()
                                .border_color(p.line)
                                .bg(p.panel)
                                .overflow_hidden()
                                .cursor_pointer()
                                .hover(move |s| s.border_color(p.accent).bg(p.hover))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.select_asset(asset.clone(), w, cx);
                                }))
                                .child(
                                    v_flex()
                                        .w_full()
                                        .when(is_visual, |el| {
                                            el.child(
                                                div()
                                                    .w_full()
                                                    .h(px(108.))
                                                    .bg(p.bg2)
                                                    .border_b_1()
                                                    .border_color(p.line)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .p(px(8.))
                                                    .when_some(preview.as_ref(), |el, pv| {
                                                        el.child(
                                                            gpui_kit::img(pv.image.clone())
                                                                .max_w_full()
                                                                .max_h_full()
                                                                .object_fit(gpui_kit::ObjectFit::Contain),
                                                        )
                                                    })
                                                    .when(preview.is_none(), |el| {
                                                        el.child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(p.ink3)
                                                                .child("…"),
                                                        )
                                                    }),
                                            )
                                        })
                                        .child(
                                            v_flex()
                                                .px(px(8.))
                                                .py(px(6.))
                                                .gap(px(2.))
                                                .child(
                                                    div()
                                                        .font_family(crate::widgets::MONO_FONT)
                                                        .text_size(px(11.5))
                                                        .text_color(p.ink)
                                                        .truncate()
                                                        .child(item.label.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .font_family(crate::widgets::MONO_FONT)
                                                        .text_size(px(10.5))
                                                        .text_color(p.ink3)
                                                        .truncate()
                                                        .child(if let Some(pv) = &preview {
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
                                                        }),
                                                ),
                                        ),
                                )
                        })
                        .collect();
                    el.child(
                        div()
                            .id("swf-gallery-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scrollbar()
                            .child(
                                h_flex()
                                    .w_full()
                                    .flex_wrap()
                                    .items_start()
                                    .gap(px(10.))
                                    .p(px(12.))
                                    .children(cards),
                            ),
                    )
                })
                .when_some(self.image_preview.as_ref(), |el, preview| {
                    let nav = self.selected_asset.as_ref().and_then(|cur| {
                        let d = doc?;
                        let list: Vec<&AssetInfo> =
                            d.assets.iter().filter(|a| a.kind == cur.kind).collect();
                        let pos = list.iter().position(|a| *a == cur)?;
                        let prev = pos.checked_sub(1).map(|i| list[i].clone());
                        let next = list.get(pos + 1).map(|&a| a.clone());
                        Some((pos + 1, list.len(), prev, next))
                    });
                    let (idx_label, prev_asset, next_asset) = match nav {
                        Some((cur_i, total, prev, next)) => (
                            format!("{cur_i} / {total} · "),
                            prev,
                            next,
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
                                                gpui_kit::img(preview.image.clone())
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
                        && (self.selected.is_some() || self.selected_asset.is_some()),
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
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .py(px(6.))
            .rounded(p.radius_sm())
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .text_size(px(11.5))
            .text_color(p.ink3)
            .child(
                div()
                    .font_family(crate::widgets::MONO_FONT)
                    .text_color(p.ink2)
                    .child(doc.map(|d| d.info()).unwrap_or_default()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(if self.exporting {
                        t("swf.exporting")
                    } else {
                        self.status.clone()
                    }),
            )
            .when_some(self.folder.clone(), |el, path| {
                el.child(
                    crate::widgets::button("folder")
                        .small()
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
            .size_full()
            .px(px(22.))
            .py(px(14.))
            .gap(px(10.))
            .text_sm()
            .bg(p.bg)
            .text_color(p.ink)
            .child(toolbar)
            .child(body)
            .when(!self.diagnostics.is_empty(), |el| {
                el.child(crate::widgets::with_tip(
                    div()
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
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::{load, matches_query, tmod, Engine, Opened};

    #[test]
    fn package_and_class_search() {
        assert!(matches_query("_kiwi/UI/Chat.as", "_kiwi.ui.chat"));
        assert!(matches_query("_kiwi/UI/Chat.as", "chat.as"));
        assert!(!matches_query("_kiwi/UI/Chat.as", "chat2"));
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
        std::fs::write(&path, payload(7)).unwrap();
        assert!(tmod::swf_bytes(&path, b).is_err());
        std::fs::remove_file(&path).unwrap();
    }
}
