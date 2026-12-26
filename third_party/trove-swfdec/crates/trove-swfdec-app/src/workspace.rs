//! The main workspace view: tag tree (left), detail pane (right), toolbar
//! and status bar. Owns the loaded `Swf` and all selection state.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::list::ListItem;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    dialog::DialogFooter,
    h_flex,
    input::{Input, InputEvent, InputState},
    label::Label,
    resizable::{h_resizable, resizable_panel, ResizableState},
    status_bar::StatusBar,
    tab::{Tab, TabBar},
    text::TextView,
    tree::{tree, TreeEvent, TreeItem, TreeState},
    v_flex, ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, TitleBar,
    WindowExt as _,
};
use gpui_kit::{
    div, px, rems, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    ObjectFit, Render, SharedString, Styled as _, StyledImage as _, Subscription, Window,
};
use swfdec_abc::Abc;
use swfdec_as3::classgen::{resolve_as3_engine, As3Engine};
use swfdec_core::tags::code;
use swfdec_core::{Swf, Tag};

use crate::{detail, preview};
use crate::export::{self, ExportKinds};
use crate::source_browser::{tag_order, SourceCatalog};
use crate::tag_tree::{AS3_BRANCH, SCRIPT_CATEGORY};

enum LoadState {
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum DetailTab {
    Overview = 0,
    Pcode = 1,
    Source = 2,
    Bytes = 3,
    Preview = 4,
}

/// The whole window content. One entity owns the loaded document, the tree
/// state and the detail selection.
type SourceKey = (String, String); // (ABC tag path, exported file path)

struct SourceText {
    raw: String,
    markdown: SharedString,
}

/// The whole window content: the loaded document, tree, and detail selection.
type PreviewKey = (String, usize, bool); // tag path, position, high detail

pub struct Workspace {
    path: Option<PathBuf>,
    swf: Option<Arc<Swf>>,
    load_state: LoadState,
    load_generation: u64,

    tree: Entity<TreeState>,
    tag_items: Vec<TreeItem>,
    source_filter: Entity<InputState>,
    source_catalog: Option<SourceCatalog>,
    source_pending: bool,
    source_ticket: u64,
    source_selected: Option<usize>,
    source_inflight: Option<SourceKey>,
    source_cache: HashMap<SourceKey, Result<SourceText, String>>,
    source_cache_order: VecDeque<SourceKey>,
    selected_path: Option<String>,
    abc_cache: HashMap<String, Result<Arc<Abc>, String>>,
    abc_method: usize,
    selected_class_ix: HashMap<String, usize>,
    scripts: HashMap<String, Vec<crate::scripts::ScriptClass>>,
    body_labels: HashMap<String, HashMap<usize, String>>,

    active_tab: DetailTab,
    preview_frame: usize,
    preview_total_frames: Option<usize>,
    preview_playing: bool,
    preview_playback_ticket: u64,
    preview_large: bool,
    preview_job: bool,
    preview_cache: HashMap<PreviewKey, Result<preview::Preview, String>>,
    preview_order: VecDeque<PreviewKey>,
    preview_bytes: usize,
    as3_engine: As3Engine,

    export_dir: Option<Entity<InputState>>,
    export_kinds: ExportKinds,

    xfl_dir: Option<Entity<InputState>>,
    xfl_fla: bool,
    xfl_scripts: bool,
    xfl_exporting: bool,

    status: Option<(SharedString, bool)>, // (message, is_error)
    truncated_tree: bool,

    resizable: Entity<ResizableState>,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let tree = cx.new(|cx| TreeState::new(cx));
        let resizable = cx.new(|_| ResizableState::default());
        let observe_tree = cx.observe(&tree, |this, tree, cx| {
            this.apply_tree_selection(&tree, cx);
        });
        let expand_source = cx.subscribe(&tree, |this, _, event, cx| {
            if matches!(event, TreeEvent::Expanded(id) if id.as_ref() == AS3_BRANCH) {
                this.request_source_catalog(cx);
            }
        });
        let source_filter = cx.new(|cx| InputState::new(window, cx)
            .placeholder("Filter AS3 files or packages"));
        let filter_changed = cx.subscribe(&source_filter, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                let reveal = !this.source_filter.read(cx).value().trim().is_empty();
                if reveal { this.request_source_catalog(cx); }
                this.refresh_source_tree(reveal, cx);
            }
        });
        // Animate recompilation needs the FD source backend by default.
        let default_engine = std::env::var_os("TSD_ENGINE").is_none().then_some("fd");
        let (as3_engine, status) = match resolve_as3_engine(default_engine) {
            Ok(engine) => (engine, None),
            Err(err) => (As3Engine::Fd, Some((format!("{err}; using FD AS3").into(), true))),
        };
        Self {
            path: None,
            swf: None,
            load_state: LoadState::Idle,
            load_generation: 0,
            tree,
            tag_items: Vec::new(),
            source_filter,
            source_catalog: None,
            source_pending: false,
            source_ticket: 0,
            source_selected: None,
            source_inflight: None,
            source_cache: HashMap::new(),
            source_cache_order: VecDeque::new(),
            selected_path: None,
            abc_cache: HashMap::new(),
            abc_method: 0,
            selected_class_ix: HashMap::new(),
            scripts: HashMap::new(),
            body_labels: HashMap::new(),
            active_tab: DetailTab::Overview,
            preview_frame: 0,
            preview_total_frames: None,
            preview_playing: false,
            preview_playback_ticket: 0,
            preview_large: false,
            preview_job: false,
            preview_cache: HashMap::new(),
            preview_order: VecDeque::new(),
            preview_bytes: 0,
            as3_engine,
            export_dir: None,
            export_kinds: ExportKinds::default(),
            xfl_dir: None,
            xfl_fla: true,
            xfl_scripts: false,
            xfl_exporting: false,
            status,
            truncated_tree: false,
            resizable,
            _subscriptions: vec![observe_tree, expand_source, filter_changed],
        }
    }

    /// Interprets a tree selection id. Prefixed ids carry more than the tag
    /// path: `m:{path}:{body}` jumps the p-code tab to a method body, `hdr`
    /// opens the synthetic file-header entry, folder ids keep the current
    /// selection (expanding a folder must not clear the detail pane).
    fn apply_tree_selection(&mut self, tree: &Entity<TreeState>, cx: &mut Context<Self>) {
        let Some(id) = tree
            .read(cx)
            .selected_entry()
            .map(|e| e.item().id.to_string())
        else {
            return;
        };
        if let Some(file) = id.strip_prefix("as3-file:").and_then(|id| id.parse::<usize>().ok()) {
            if self.source_selected != Some(file) {
                self.stop_preview_playback();
                self.source_selected = Some(file);
                self.request_selected_source(cx);
                cx.notify();
            }
            return;
        }
        let is_tag = id == "hdr" || ["t:", "c:", "m:"].iter().any(|prefix| id.starts_with(prefix));
        let mut changed = is_tag && self.source_selected.take().is_some();
        if id == "hdr" {
            if self.selected_path.as_deref() != Some("hdr") {
                self.selected_path = Some("hdr".into());
                self.active_tab = DetailTab::Overview;
                changed = true;
            }
        } else if let Some(rest) = id.strip_prefix("m:") {
            // m:{tag path}:{body ix}:{class ix}
            let mut parts = rest.rsplitn(3, ':');
            let class_ix = parts
                .next()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let body = parts
                .next()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let tag_path = parts.next().unwrap_or("").to_string();
            if self.selected_path.as_deref() != Some(tag_path.as_str())
                || self.abc_method != body
                || self.active_tab != DetailTab::Source
                || self.selected_class_ix.get(&tag_path) != Some(&class_ix)
            {
                self.selected_path = Some(tag_path.clone());
                self.abc_method = body;
                self.selected_class_ix.insert(tag_path, class_ix);
                self.active_tab = DetailTab::Source;
                changed = true;
            }
        } else if let Some(rest) = id.strip_prefix("c:") {
            // c:{tag path}:{class ix}:{ctor}:{name}
            let mut parts = rest.splitn(4, ':');
            let tag_path = parts.next().unwrap_or("").to_string();
            let class_ix = parts
                .next()
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(0);
            let ctor = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            if self.selected_path.as_deref() != Some(tag_path.as_str())
                || self.active_tab != DetailTab::Source
                || self.selected_class_ix.get(&tag_path) != Some(&class_ix)
            {
                self.selected_path = Some(tag_path.clone());
                self.abc_method = ctor;
                self.selected_class_ix.insert(tag_path, class_ix);
                self.active_tab = DetailTab::Source;
                changed = true;
            }
        } else if let Some(tag_path) = id.strip_prefix("t:") {
            if self.selected_path.as_deref() != Some(tag_path) {
                self.selected_path = Some(tag_path.to_string());
                let info = self.swf.as_ref().and_then(|swf| preview::timeline_position(swf, tag_path));
                self.preview_frame = info.map_or(0, |(start, _)| start);
                self.preview_total_frames = info.map(|(_, count)| count);
                if self.selected_tag().is_some_and(|tag| preview::available(tag.code)) {
                    self.active_tab = DetailTab::Preview;
                } else if self.active_tab == DetailTab::Preview {
                    self.active_tab = DetailTab::Overview;
                }
                changed = true;
            }
        }
        if changed {
            self.stop_preview_playback();
            cx.notify();
        }
    }

    // ---- commands ---------------------------------------------------------

    fn load_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.load_generation += 1;
        let generation = self.load_generation;
        self.load_state = LoadState::Loading;
        self.status = None;
        self.selected_path = None;
        self.abc_cache.clear();
        self.preview_cache.clear();
        self.preview_order.clear();
        self.preview_bytes = 0;
        self.preview_total_frames = None;
        self.stop_preview_playback();
        self.preview_frame = 0;
        self.preview_job = false;
        self.tag_items.clear();
        self.reset_source_browser(cx);
        self.source_filter.update(cx, |input, cx| input.set_value("", window, cx));
        self.selected_class_ix.clear();
        self.abc_method = 0;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let parsed = cx
                .background_spawn(async move {
                    let data = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let swf = Swf::parse_owned(data).map_err(|e| e.to_string())?;
                    // Parse ABC and collect plain metadata off the UI thread.
                    // Only GPUI's Rc-backed tree construction stays on it.
                    let mut abc_cache = HashMap::new();
                    let mut scripts = HashMap::new();
                    let mut body_labels = HashMap::new();
                    collect_abc(&swf.timeline, "", &mut |path, code, body| {
                        match detail::parse_abc(code, body) {
                            Ok(abc) => {
                                let classes = crate::scripts::extract_classes(&abc);
                                body_labels.insert(path.to_string(), crate::scripts::body_labels(&abc, &classes));
                                scripts.insert(path.to_string(), classes);
                                abc_cache.insert(path.to_string(), Ok(abc));
                            }
                            Err(error) => { abc_cache.insert(path.to_string(), Err(error)); }
                        }
                    });
                    Ok::<_, String>((path, swf, abc_cache, scripts, body_labels))
                })
                .await;

            this.update(cx, |ws, cx| {
                if ws.load_generation != generation {
                    return; // a newer open superseded this one
                }
                match parsed {
                    Ok((p, swf, abc_cache, scripts, body_labels)) => {
                        ws.tag_items = crate::tag_tree::build_tree(&swf, &scripts);
                        ws.refresh_source_tree(false, cx);
                        ws.abc_cache = abc_cache;
                        ws.scripts = scripts;
                        ws.body_labels = body_labels;
                        ws.truncated_tree = false;
                        ws.path = Some(p);
                        ws.swf = Some(Arc::new(swf));
                        ws.load_state = LoadState::Loaded;
                        ws.selected_path = None;
                        ws.status = None;
                    }
                    Err(e) => {
                        ws.load_state = LoadState::Failed(e.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_as(&mut self, cx: &mut Context<Self>) {
        let Some(swf) = &self.swf else { return };
        let Some(path) = &self.path else { return };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "movie.swf".to_string());
        let Some(target) = rfd::FileDialog::new()
            .add_filter("SWF", &["swf"])
            .set_file_name(&file_name)
            .set_title("Save SWF As")
            .save_file()
        else {
            return;
        };
        let result = swf.save(swf.header.compression).and_then(|bytes| {
            std::fs::write(&target, bytes).map_err(|e| swfdec_core::Error::Compress(e.to_string()))
        });
        self.status = Some(match result {
            Ok(()) => (format!("Saved {}", target.display()).into(), false),
            Err(e) => (format!("Save failed: {e}").into(), true),
        });
        cx.notify();
    }

    fn open_export_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.swf.is_none() {
            return;
        }
        let default_dir = self
            .path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().to_string()))
            .unwrap_or_else(|| ".".to_string());

        let dir_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Output directory")
                .default_value(default_dir)
        });
        self.export_dir = Some(dir_input.clone());
        let ws = cx.entity();

        window.open_dialog(cx, move |dialog, _, cx| {
            let ws = ws.clone();
            let kinds = ws.read(cx).export_kinds;
            let dir_input = dir_input.clone();
            let ws_check = ws.clone();
            dialog
                .title("Export assets")
                .child(
                    v_flex()
                        .gap_3()
                        .child(Label::new("Destination"))
                        .child(Input::new(&dir_input))
                        .child(Label::new("Kinds"))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(kind_checkbox(
                                    "k-images",
                                    "Images (PNG / original)",
                                    kinds.images,
                                    ExportKindSlot::Images,
                                    ws_check.clone(),
                                ))
                                .child(kind_checkbox(
                                    "k-shapes",
                                    "Shapes (SVG)",
                                    kinds.shapes,
                                    ExportKindSlot::Shapes,
                                    ws_check.clone(),
                                ))
                                .child(kind_checkbox(
                                    "k-texts",
                                    "Texts",
                                    kinds.texts,
                                    ExportKindSlot::Texts,
                                    ws_check.clone(),
                                ))
                                .child(kind_checkbox(
                                    "k-binary",
                                    "Binary data",
                                    kinds.binary,
                                    ExportKindSlot::Binary,
                                    ws_check.clone(),
                                )),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("export-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("export-run")
                                .primary()
                                .label("Export")
                                .on_click(move |_, window, cx| {
                                    let dir = dir_input.read(cx).value().to_string();
                                    ws.update(cx, |ws, cx| ws.run_export(PathBuf::from(&dir), cx));
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    fn run_export(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let Some(swf) = &self.swf else { return };
        match export::run_export(swf, &dir, self.export_kinds) {
            Ok(summary) => {
                self.status = Some((
                    format!(
                        "Exported {} asset(s) to {}",
                        summary.total(),
                        summary.outdir.display()
                    )
                    .into(),
                    false,
                ));
            }
            Err(e) => {
                self.status = Some((format!("Export failed: {e}").into(), true));
            }
        }
        cx.notify();
    }

    fn open_xfl_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.swf.is_none() || self.xfl_exporting {
            return;
        }
        // Output is a folder in both XFL and packed FLA modes.
        let default_out = self
            .path
            .as_ref()
            .map(|p| {
                let mut stem = p
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "movie".into());
                stem.push_str("-flash");
                p.with_file_name(stem).to_string_lossy().to_string()
            })
            .unwrap_or_else(|| "movie-flash".to_string());

        let out_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Output folder for the Flash project")
                .default_value(default_out)
        });
        self.xfl_dir = Some(out_input.clone());
        let ws = cx.entity();

        window.open_dialog(cx, move |dialog, _, cx| {
            let ws = ws.clone();
            let out_input = out_input.clone();
            let ws_check = ws.clone();
            let fla = ws_check.read(cx).xfl_fla;
            let scripts = ws_check.read(cx).xfl_scripts;
            let engine = ws_check.read(cx).as3_engine;
            dialog
                .title("Export Flash project (XFL / FLA)")
                .child(
                    v_flex()
                        .gap_3()
                        .child(Label::new("Output path"))
                        .child(Input::new(&out_input))
                        .child(
                            Checkbox::new("xfl-fla")
                                .checked(fla)
                                .label("Pack as .fla (zip); unchecked writes an XFL directory")
                                .on_click({
                                    let ws = ws_check.clone();
                                    move |checked: &bool, _, cx| {
                                        ws.update(cx, |ws, _| ws.xfl_fla = *checked);
                                    }
                                }),
                        )
                        .child(
                            Checkbox::new("xfl-scripts")
                                .checked(scripts)
                                .label(format!("Write AS3 files next to the project ({engine}; FD recommended for Animate)"))
                                .on_click({
                                    let ws = ws_check.clone();
                                    move |checked: &bool, _, cx| {
                                        ws.update(cx, |ws, _| ws.xfl_scripts = *checked);
                                    }
                                }),
                        )
                        .child(
                            Label::new(
                                "Exports shapes, sprites/buttons, bitmaps, texts, sounds, \
                                 filters, frame scripts (Script Layer), classic tweens, \
                                 scenes and fonts. Not exported: motion-object tweens, video.",
                            )
                            .text_color(cx.theme().muted_foreground),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("xfl-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("xfl-run").primary().label("Export").on_click(
                            move |_, window, cx| {
                                let out = out_input.read(cx).value().to_string();
                                ws.update(cx, |ws, cx| ws.run_xfl_export(PathBuf::from(&out), cx));
                                window.close_dialog(cx);
                            },
                        )),
                )
        });
    }

    fn run_xfl_export(&mut self, out: PathBuf, cx: &mut Context<Self>) {
        let Some(swf) = self.swf.clone() else { return };
        if self.xfl_exporting {
            return;
        }
        if out.as_os_str().is_empty() {
            self.status = Some(("Choose an output folder for the Flash project.".into(), true));
            cx.notify();
            return;
        }
        let opts = crate::source::flash_options(
            self.path.as_deref(),
            self.xfl_fla,
            self.xfl_scripts,
            self.as3_engine,
        );
        let generation = self.load_generation;
        self.xfl_exporting = true;
        self.status = Some(("Exporting Flash project...".into(), false));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move {
                swfdec_xfl::export(&swf, &out, &opts)
            }).await;
            this.update(cx, |ws, cx| {
                ws.xfl_exporting = false;
                if generation == ws.load_generation {
                    ws.status = Some(match result {
                        Ok(summary) => {
                            let scripts_note = summary.script_engine.map(|engine| {
                                format!(", {} AS3 file(s) via {engine}", summary.script_files)
                            }).unwrap_or_default();
                            let diagnostics_note = summary.script_diagnostics_path.as_ref()
                                .map(|path| format!("; AS3 diagnostics: {}", path.display()))
                                .unwrap_or_default();
                            (format!(
                                "Exported Flash project: {} symbol(s), {} bitmap(s), {} text(s), {} layer(s), {} frame(s){scripts_note}{diagnostics_note}: {}",
                                summary.symbols,
                                summary.bitmaps,
                                summary.texts,
                                summary.layers,
                                summary.frames,
                                summary.out_path.display()
                            ).into(), false)
                        }
                        Err(error) => (format!("XFL export failed: {error}").into(), true),
                    });
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    fn reset_source_browser(&mut self, cx: &mut Context<Self>) {
        self.source_ticket += 1;
        self.source_pending = false;
        self.source_catalog = None;
        self.source_selected = None;
        self.source_inflight = None;
        self.source_cache.clear();
        self.source_cache_order.clear();
        self.refresh_source_tree(false, cx);
    }

    fn refresh_source_tree(&mut self, reveal: bool, cx: &mut Context<Self>) {
        let query = self.source_filter.read(cx).value();
        if let Some(branch) = self.tag_items.iter_mut()
            .find(|item| item.id.as_ref() == SCRIPT_CATEGORY)
            .and_then(|item| item.children.iter_mut().find(|child| child.id.as_ref() == AS3_BRANCH))
        {
            let (mut files, matched) = self.source_catalog.as_ref()
                .map(|catalog| catalog.tree(query.as_ref())).unwrap_or_default();
            let mut label = "AS3 源码".to_string();
            let empty = if let Some(catalog) = &self.source_catalog {
                label.push_str(&format!(" ({matched}/{})", catalog.files.len()));
                if catalog.files.is_empty() { "No AS3 source files available" }
                else { "No matching source files" }
            } else if self.source_pending {
                "Preparing AS3 source files..."
            } else {
                "Expand to load AS3 files"
            };
            if files.is_empty() {
                files.push(TreeItem::new("as3-state", empty).disabled(true));
            }
            if let Some(catalog) = &self.source_catalog {
                if catalog.failed_abcs > 0 {
                    files.push(TreeItem::new("as3-diagnostics",
                        format!("{} ABC block(s) could not be fully decompiled", catalog.failed_abcs))
                        .disabled(true));
                }
            }
            branch.label = label.into();
            branch.children = files;
            if reveal {
                branch.clone().expanded(true);
            }
        }
        let items = self.tag_items.clone();
        self.tree.update(cx, |tree, cx| {
            let selected = tree.selected_item().map(|item| item.id.clone())
                .filter(|id| !id.starts_with("as3-file:") || self.source_selected.is_some());
            tree.set_items(items, cx);
            if reveal {
                tree.reveal_item(&AS3_BRANCH.into(), gpui_kit::ScrollStrategy::Top, cx);
            }
            tree.set_selected_index(selected.and_then(|id| tree.index_of(&id)), cx);
        });
        cx.notify();
    }

    fn request_source_catalog(&mut self, cx: &mut Context<Self>) {
        if self.source_pending || self.source_catalog.is_some()
            || !matches!(self.load_state, LoadState::Loaded)
        {
            return;
        }
        let engine = self.as3_engine;
        let abcs: Vec<_> = self.abc_cache.iter()
            .filter_map(|(path, abc)| abc.as_ref().ok().map(|abc| (path.clone(), abc.clone())))
            .collect();
        let failed = self.abc_cache.len() - abcs.len();
        let ticket = self.source_ticket;
        self.source_pending = true;
        self.refresh_source_tree(false, cx);
        cx.spawn(async move |this, cx| {
            let catalog = cx.background_spawn(async move {
                SourceCatalog::index(abcs, engine, failed)
            }).await;
            this.update(cx, |ws, cx| {
                if ws.source_ticket == ticket {
                    ws.source_pending = false;
                    ws.source_catalog = Some(catalog);
                    ws.refresh_source_tree(false, cx);
                }
            }).ok();
        }).detach();
    }

    fn selected_source_key(&self) -> Option<SourceKey> {
        if let Some(index) = self.source_selected {
            let file = self.source_catalog.as_ref()?.files.get(index)?;
            return Some((file.tag.clone(), file.path.clone()));
        }
        if self.active_tab != DetailTab::Source { return None; }
        let tag = self.selected_path.as_ref()?;
        let abc = self.abc_cache.get(tag)?.as_ref().ok()?;
        let index = self.selected_class_ix.get(tag).copied().unwrap_or(0);
        let path = swfdec_as3::classgen::source_path_for_class(abc, self.as3_engine, index)?;
        Some((tag.clone(), path))
    }

    fn request_selected_source(&mut self, cx: &mut Context<Self>) {
        if self.source_inflight.is_some() { return; }
        let Some(key) = self.selected_source_key() else { return };
        if self.source_cache.contains_key(&key) { return; }
        let Some(Ok(abc)) = self.abc_cache.get(&key.0) else { return };
        let Some(swf) = &self.swf else { return };
        let abc = abc.clone();
        let path = key.1.clone();
        let engine = self.as3_engine;
        let metadata = crate::source::movie_metadata(swf);
        let mut abcs: Vec<_> = self.abc_cache.iter()
            .filter_map(|(path, abc)| abc.as_ref().ok().map(|abc| (tag_order(path), abc.clone())))
            .collect();
        abcs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let ticket = self.source_ticket;
        self.source_inflight = Some(key.clone());
        cx.spawn(async move |this, cx| {
            let source = cx.background_spawn(async move {
                let all: Vec<_> = abcs.iter().map(|(_, abc)| abc.as_ref()).collect();
                let export = swfdec_as3::classgen::render_source_file(
                    &abc, &swfdec_xfl::player_traits(), engine, &all, Some(&metadata), &path,
                );
                let raw = export.files.into_iter().find(|(name, _)| name == &path)
                    .map(|(_, text)| text).ok_or_else(|| {
                        export.diagnostics.lines().find(|l| l.starts_with("ERROR "))
                            .unwrap_or("No source was generated for this file").to_string()
                    })?;
                let markdown = SharedString::from(format!("~~~actionscript\n{raw}\n~~~"));
                Ok(SourceText { raw, markdown })
            }).await;
            this.update(cx, |ws, cx| {
                if ticket != ws.source_ticket { return; }
                ws.source_inflight = None;
                const MAX_PREVIEWS: usize = 32;
                if ws.source_cache_order.len() == MAX_PREVIEWS {
                    if let Some(oldest) = ws.source_cache_order.pop_front() {
                        ws.source_cache.remove(&oldest);
                    }
                }
                ws.source_cache_order.push_back(key.clone());
                ws.source_cache.insert(key, source);
                // Rapid navigation coalesces pending work to the latest file.
                ws.request_selected_source(cx);
                cx.notify();
            }).ok();
        }).detach();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        use gpui_kit::component::{Theme, ThemeMode};
        let next = match Theme::global(cx).mode {
            ThemeMode::Light => ThemeMode::Dark,
            _ => ThemeMode::Light,
        };
        Theme::change(next, None, cx);
    }

    // ---- selection helpers ------------------------------------------------

    fn selected_tag(&self) -> Option<&Tag> {
        let path = self.selected_path.as_deref()?;
        let swf = self.swf.as_ref()?;
        swfdec_core::tags::find_by_path(&swf.timeline, path).ok()
    }

    // ---- rendering --------------------------------------------------------

    fn render_toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let loaded = matches!(self.load_state, LoadState::Loaded);
        let loading = matches!(self.load_state, LoadState::Loading);
        let file_label = self
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        h_flex()
            .gap_2()
            .px_2()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("open")
                    .icon(IconName::FolderOpen)
                    .label("Open…")
                    .disabled(loading)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let path = rfd::FileDialog::new()
                            .add_filter("SWF", &["swf"])
                            .set_title("Open SWF")
                            .pick_file();
                        if let Some(path) = path {
                            this.load_path(path, window, cx);
                        }
                    })),
            )
            .child(
                Button::new("save-as")
                    .icon(IconName::File)
                    .label("Save As…")
                    .disabled(!loaded)
                    .on_click(cx.listener(|this, _, _, cx| this.save_as(cx))),
            )
            .child(
                Button::new("export")
                    .icon(IconName::HardDrive)
                    .label("Export…")
                    .disabled(!loaded)
                    .on_click(
                        cx.listener(|this, _, window, cx| this.open_export_dialog(window, cx)),
                    ),
            )
            .child(
                Button::new("export-fla")
                    .icon(IconName::File)
                    .label("Export FLA…")
                    .disabled(!loaded || self.xfl_exporting)
                    .on_click(cx.listener(|this, _, window, cx| this.open_xfl_dialog(window, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scrollbar()
                    .child(Label::new(file_label).text_color(cx.theme().muted_foreground)),
            )
            .child(
                Button::new("as3-engine")
                    .ghost()
                    .label(match self.as3_engine {
                        As3Engine::Legacy => "AS3: Legacy",
                        As3Engine::Fd => "AS3: FD",
                    })
                    .tooltip("Switch AS3 engine for Source and XFL/FLA script export")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.as3_engine = match this.as3_engine {
                            As3Engine::Legacy => As3Engine::Fd,
                            As3Engine::Fd => As3Engine::Legacy,
                        };
                        let loaded = this.source_catalog.is_some() || this.source_pending;
                        this.reset_source_browser(cx);
                        if loaded {
                            this.request_source_catalog(cx);
                        }
                    })),
            )
            .child(
                Button::new("theme")
                    .ghost()
                    .icon(IconName::Sun)
                    .tooltip("Toggle light / dark")
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
            )
    }

    fn render_tree_panel(&self, cx: &Context<Self>) -> impl IntoElement {
        let mut panel = v_flex().size_full().min_w_0();
        if !self.abc_cache.is_empty() && matches!(self.load_state, LoadState::Loaded) {
            panel = panel.child(div().p_2().child(Input::new(&self.source_filter).small()));
        }
        panel.child(self.render_tag_tree(cx))
    }

    fn render_source_file(&self, cx: &mut Context<Self>) -> AnyElement {
        let file = self.source_catalog.as_ref().and_then(|catalog| {
            catalog.files.get(self.source_selected?)
        });
        let Some(file) = file else {
            return div().flex().size_full().items_center().justify_center()
                .text_color(cx.theme().muted_foreground)
                .child(if self.source_pending { "Preparing AS3 source files..." }
                    else { "Select an .as file to view its source" })
                .into_any_element();
        };
        let key = (file.tag.clone(), file.path.clone());
        let source = match self.source_cache.get(&key) {
            None => return h_flex().gap_2().p_3().child(Spinner::new())
                .child(format!("Decompiling {}...", file.path)).into_any_element(),
            Some(Err(error)) => return div().p_3().child(format!("{}: {error}", file.path)).into_any_element(),
            Some(Ok(source)) => source,
        };
        let engine = match self.as3_engine {
            As3Engine::Fd => "FD",
            As3Engine::Legacy => "Legacy",
        };
        v_flex().size_full().min_h_0().min_w_0()
            .child(h_flex().gap_2().p_2().border_b_1().border_color(cx.theme().border)
                .child(div().min_w_0().flex_1().overflow_x_scrollbar().child(file.path.clone()))
                .child(div().text_color(cx.theme().muted_foreground)
                    .child(format!("{engine} / ABC {}", file.tag)))
                .child(Button::new("as3-copy").small().label("Copy source")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(Ok(source)) = this.selected_source_key().and_then(|key| this.source_cache.get(&key)) {
                            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(source.raw.clone()));
                        }
                    }))))
            .child(TextView::markdown(
                SharedString::from(format!("as3-preview:{}", self.source_selected.unwrap_or(0))),
                source.markdown.clone(),
            ).scrollable(true).flex_1().min_h_0())
            .into_any_element()
    }

    fn render_tag_tree(&self, cx: &Context<Self>) -> impl IntoElement {
        let has_file = self.swf.is_some();
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .bg(cx.theme().background)
            .child(if has_file {
                if self.truncated_tree {
                    div()
                        .p_2()
                        .text_color(cx.theme().muted_foreground)
                        .child("Tag stream exceeds the tree budget; showing the first entries")
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scrollbar()
                        .id("tree-scroll")
                        .child(tree(&self.tree, |ix, entry, selected, _, _| {
                            let item = entry.item();
                            let icon = if entry.is_folder() {
                                if entry.is_expanded() {
                                    IconName::FolderOpen
                                } else {
                                    IconName::Folder
                                }
                            } else {
                                IconName::File
                            };
                            ListItem::new(ix)
                                .selected(selected)
                                .pl(px(14.) * (entry.depth() as f32 + 1.))
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .min_w_0()
                                        .child(Icon::new(icon).small())
                                        .child(item.label.clone()),
                                )
                        }))
                        .into_any_element()
                }
            } else {
                self.render_empty_state(cx).into_any_element()
            })
    }

    fn render_empty_state(&self, cx: &Context<Self>) -> impl IntoElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(IconName::FolderOpen).large())
            .child(Label::new("Open a SWF to inspect its tags"))
            .child(
                Button::new("empty-open")
                    .primary()
                    .icon(IconName::FolderOpen)
                    .label("Open…"),
            )
    }

    fn render_detail_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_selection = self.selected_path.as_deref().is_some_and(|p| !p.is_empty());
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .bg(cx.theme().background)
            .child(if has_selection {
                let active = self.active_tab as usize;
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .child(
                        TabBar::new("detail-tabs")
                            .selected_index(active)
                            .on_click(cx.listener(|this, index: &usize, _, cx| {
                                this.active_tab = match *index {
                                    1 => DetailTab::Pcode,
                                    2 => DetailTab::Source,
                                    3 => DetailTab::Bytes,
                                    4 => DetailTab::Preview,
                                    _ => DetailTab::Overview,
                                };
                                if this.active_tab != DetailTab::Preview {
                                    this.stop_preview_playback();
                                }
                                cx.notify();
                            }))
                            .child(Tab::new().label("Overview"))
                            .child(Tab::new().label("P-code"))
                            .child(Tab::new().label("Source"))
                            .child(Tab::new().label("Bytes"))
                            .child(Tab::new().label("预览")),
                    )
                    .child(self.render_tab_content(cx))
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_color(cx.theme().muted_foreground)
                    .child(Label::new("Select a tag to inspect it"))
                    .into_any_element()
            })
    }

    fn preview_key(&self) -> Option<PreviewKey> {
        if self.active_tab != DetailTab::Preview || self.source_selected.is_some() {
            return None;
        }
        let tag = self.selected_tag()?;
        if !preview::available(tag.code) { return None; }
        let position = if self.preview_total_frames.is_some() || preview::font_tag(tag.code) {
            self.preview_frame
        } else {
            0
        };
        let path = self.selected_path.clone()?;
        let root_frame = !path.contains('/') && matches!(tag.code, code::SHOW_FRAME | code::FRAME_LABEL);
        let large_stage = root_frame && self.swf.as_ref().is_some_and(|swf| {
            swf.frame_rect.width_px().max(swf.frame_rect.height_px()) > 704.
        });
        let detail = !self.preview_playing && self.preview_total_frames.is_some()
            && (large_stage || (self.preview_large && !root_frame));
        Some((path, position, detail))
    }

    fn stop_preview_playback(&mut self) {
        self.preview_playing = false;
        self.preview_playback_ticket = self.preview_playback_ticket.wrapping_add(1);
    }

    fn toggle_preview_playback(&mut self, cx: &mut Context<Self>) {
        if self.preview_playing {
            self.stop_preview_playback();
            cx.notify();
            return;
        }
        let Some(total) = self.preview_total_frames.filter(|&count| count > 1) else { return };
        let Some((path, _, _)) = self.preview_key() else { return };
        let fps = self.swf.as_ref().map_or(24., |swf| swf.frame_rate);
        let fps = if fps.is_finite() && fps > 0. { fps.clamp(1., 120.) } else { 24. };
        let interval = Duration::from_secs_f64(1. / f64::from(fps));
        self.preview_playing = true;
        self.preview_playback_ticket = self.preview_playback_ticket.wrapping_add(1);
        let ticket = self.preview_playback_ticket;
        self.request_preview(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut delay = Duration::ZERO;
            loop {
                if !delay.is_zero() {
                    cx.background_executor().timer(delay).await;
                }
                let next_delay = this.update(cx, |ws, cx| {
                    if !ws.preview_playing || ws.preview_playback_ticket != ticket {
                        return None;
                    }
                    let Some(current) = ws.preview_key().filter(|key| key.0 == path) else {
                        ws.stop_preview_playback();
                        return None;
                    };
                    let following = (current.0.clone(), (current.1 + 1) % total, false);
                    match ws.preview_cache.get(&current) {
                        None => {
                            ws.request_preview_for(current, cx);
                            Some(interval.min(Duration::from_millis(16)))
                        }
                        Some(Err(_)) => {
                            ws.stop_preview_playback();
                            cx.notify();
                            None
                        }
                        Some(Ok(_)) if delay.is_zero() => {
                            ws.request_preview_for(following, cx);
                            Some(interval)
                        }
                        Some(Ok(_)) => {
                            if ws.preview_cache.contains_key(&following) {
                                ws.preview_frame = following.1;
                                // Keep the currently displayed image visible while building the next one.
                                ws.request_preview_for((path.clone(), (following.1 + 1) % total, false), cx);
                                cx.notify();
                                Some(interval)
                            } else {
                                ws.request_preview_for(following, cx);
                                Some(interval.min(Duration::from_millis(16)))
                            }
                        }
                    }
                }).ok().flatten();
                let Some(next) = next_delay else { break };
                delay = next;
            }
        }).detach();
    }

    fn request_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.preview_key() {
            self.request_preview_for(key, cx);
        }
    }

    fn preview_byte_len(result: &Result<preview::Preview, String>) -> usize {
        result.as_ref().ok().and_then(|data| data.image.as_ref())
            .and_then(|image| image.as_bytes(0)).map_or(0, |bytes| bytes.len())
    }

    fn request_preview_for(&mut self, key: PreviewKey, cx: &mut Context<Self>) {
        if self.preview_job || self.preview_cache.contains_key(&key) { return; }
        let Some(swf) = self.swf.clone() else { return };
        self.preview_job = true;
        let generation = self.load_generation;
        cx.spawn(async move |this, cx| {
            let worker_key = key.clone();
            let result = cx.background_spawn(async move {
                preview::build_with_detail(&swf, &worker_key.0, worker_key.1, worker_key.2).map_err(|e| e.to_string())
            }).await;
            this.update(cx, |ws, cx| {
                if ws.load_generation != generation { return; }
                ws.preview_job = false;
                let size = Self::preview_byte_len(&result);
                let visible = ws.preview_key();
                while ws.preview_order.len() >= 48 || ws.preview_bytes + size > 48 * 1024 * 1024 {
                    let Some(index) = ws.preview_order.iter().position(|item| Some(item) != visible.as_ref()) else { break };
                    let oldest = ws.preview_order.remove(index).unwrap();
                    if let Some(removed) = ws.preview_cache.remove(&oldest) {
                        ws.preview_bytes -= Self::preview_byte_len(&removed);
                    }
                }
                ws.preview_bytes += size;
                ws.preview_order.push_back(key.clone());
                ws.preview_cache.insert(key, result);
                ws.request_preview(cx);
                cx.notify();
            }).ok();
        }).detach();
    }

    fn render_preview(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(key) = self.preview_key() else {
            return div().p_3().child("此标签没有可视内容").into_any_element();
        };
        let toolbar = self.render_preview_toolbar(&key, cx);
        let content = self.render_preview_content(&key, cx);
        v_flex().flex_1().min_h_0().min_w_0().p_3().gap_2()
            .child(toolbar).child(content).into_any_element()
    }

    // Keep the toolbar and image builders in separate stack frames. In a debug
    // build, GPUI's by-value element builders allocate large temporary Divs.
    #[inline(never)]
    fn render_preview_toolbar(&self, key: &PreviewKey, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = h_flex().gap_2().items_center();
        let timeline = self.preview_total_frames;
        let font_pages = self.preview_cache.get(key).and_then(|data| data.as_ref().ok())
            .map_or(0, |data| data.font_pages);
        let count = timeline.unwrap_or(font_pages);
        if timeline.is_some() && count > 1 {
            bar = bar.child(Button::new("preview-play-toggle").small()
                .label(if self.preview_playing { "暂停" } else { "播放" })
                .on_click(cx.listener(|this, _, _, cx| this.toggle_preview_playback(cx))));
        }
        bar = bar.child(Button::new("preview-size-toggle").small()
            .label(if self.preview_large { "缩小" } else { "放大" })
            .on_click(cx.listener(|this, _, _, cx| {
                this.preview_large = !this.preview_large;
                cx.notify();
            })));
        if count > 0 {
            let unit = if timeline.is_some() { "帧" } else { "页" };
            bar = bar.child(self.preview_step_button("preview-prev-frame", -1, unit, count, cx));
            bar = bar.child(Label::new(format!("{} / {count}", (self.preview_frame + 1).min(count))));
            bar = bar.child(self.preview_step_button("preview-next-frame", 1, unit, count, cx));
        }
        bar.into_any_element()
    }

    #[inline(never)]
    fn preview_step_button(
        &self, id: &'static str, step: isize, unit: &str, count: usize, cx: &Context<Self>,
    ) -> AnyElement {
        let frame = self.preview_frame;
        let next = frame.saturating_add_signed(step).min(count - 1);
        let direction = if step < 0 { "上一" } else { "下一" };
        Button::new(id).small().label(format!("{direction}{unit}")).disabled(frame == next)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.stop_preview_playback();
                this.preview_frame = this.preview_frame.saturating_add_signed(step).min(count - 1);
                this.request_preview(cx);
                cx.notify();
            }))
            .into_any_element()
    }

    #[inline(never)]
    fn render_preview_content(&self, key: &PreviewKey, cx: &mut Context<Self>) -> AnyElement {
        let mut panel = v_flex().flex_1().min_h_0().min_w_0().gap_2();
        let result = self.preview_cache.get(key);
        let fallback = (key.0.clone(), key.1, !key.2);
        let fallback = self.preview_cache.get(&fallback).filter(|entry| entry.is_ok());
        let result = match result {
            Some(Ok(_)) => result,
            _ => fallback.or(result),
        };
        match result {
            None => panel.child(h_flex().gap_2().child(Spinner::new()).child("正在生成预览…")),
            Some(Err(error)) => panel.child(Label::new(format!("无法预览：{error}"))),
            Some(Ok(data)) => {
                panel = panel.child(Label::new(data.caption.clone()));
                if let Some(image) = &data.image {
                    let mut canvas = div().flex_1().min_h_0().w_full().overflow_hidden()
                        .rounded_md().bg(gpui_kit::rgb(0xdde3ea));
                    if !self.preview_large {
                        canvas = canvas.max_w(px(540.)).max_h(px(340.));
                    }
                    let fit = if self.preview_large { ObjectFit::Contain } else { ObjectFit::ScaleDown };
                    panel = panel.child(canvas.child(gpui_kit::img(image.clone()).object_fit(fit).size_full()));
                } else {
                    let message = if data.text.is_empty() { "这一项没有可绘制内容" } else { "下方显示可读取的文本" };
                    panel = panel.child(Label::new(message));
                }
                if !data.text.is_empty() {
                    panel = panel.child(div().id("preview-text-content").max_h(px(120.))
                        .overflow_y_scrollbar().child(data.text.clone()));
                }
                if let Some(note) = &data.note {
                    panel = panel.child(div().text_sm().text_color(cx.theme().muted_foreground).child(note.clone()));
                }
                panel
            }
        }.into_any_element()
    }

    fn render_tab_content(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.request_selected_source(cx);
        if self.selected_path.as_deref() == Some("hdr") {
            return self.render_header_overview(cx);
        }
        if self.active_tab == DetailTab::Preview {
            self.request_preview(cx);
            return self.render_preview(cx);
        }
        self.render_inspection_tab(cx)
    }

    // Do not reserve the stack space of the source/byte views on the preview path.
    #[inline(never)]
    fn render_inspection_tab(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let version = self.swf.as_ref().map(|s| s.header.version).unwrap_or(0);
        let Some(tag) = self.selected_tag().cloned() else {
            return div().into_any_element();
        };
        match self.active_tab {
            DetailTab::Preview => unreachable!(),
            DetailTab::Overview => {
                let mut fields = detail::tag_fields(&tag, version);
                if tag.code == code::DO_ABC2 || tag.code == code::DO_ABC {
                    let path = self.selected_path.clone().unwrap_or_default();
                    if let Some(classes) = self.scripts.get(&path) {
                        fields.push(("Classes".into(), classes.len().to_string()));
                        for c in classes {
                            let full = if c.package.is_empty() {
                                c.name.clone()
                            } else {
                                format!("{}.{}", c.package, c.name)
                            };
                            fields.push((
                                "Class".into(),
                                format!("{full} ({} methods)", c.methods.len() + 1),
                            ));
                        }
                    }
                }
                let content = Self::render_field_rows(fields, true, cx);
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .id("overview-scroll")
                    .child(content)
                    .into_any_element()
            }
            DetailTab::Source => {
                let path = self.selected_path.clone().unwrap_or_default();
                if tag.code != code::DO_ABC && tag.code != code::DO_ABC2 {
                    return div()
                        .p_3()
                        .text_color(cx.theme().muted_foreground)
                        .child("source is available on DoABC tags")
                        .into_any_element();
                }
                let Some(key) = self.selected_source_key() else {
                    let error = self.abc_cache.get(&path).and_then(|r| r.as_ref().err())
                        .cloned().unwrap_or_else(|| "No source file for this class".to_string());
                    return div().p_3().child(error).into_any_element();
                };
                match self.source_cache.get(&key) {
                    None => h_flex().gap_2().p_3().child(Spinner::new())
                        .child(format!("Decompiling {}...", key.1)).into_any_element(),
                    Some(Err(error)) => div().p_3().child(error.clone()).into_any_element(),
                    Some(Ok(source)) => v_flex().size_full().min_h_0().gap_2()
                        .child(Label::new(format!("{} source: {}", self.as3_engine, key.1)))
                        .child(TextView::markdown(
                            SharedString::from(format!("doabc-source:{}/{}", key.0, key.1)),
                            source.markdown.clone(),
                        ).scrollable(true).flex_1().min_h_0()).into_any_element(),
                }
            }
            DetailTab::Pcode => match self.render_pcode(&tag) {
                Ok((header, body)) => {
                    let is_abc = tag.code == code::DO_ABC || tag.code == code::DO_ABC2;
                    let nav = if is_abc {
                        let path = self.selected_path.clone().unwrap_or_default();
                        let count = self
                            .abc_cache
                            .get(&path)
                            .and_then(|r| r.as_ref().ok())
                            .map(|a| a.bodies.len())
                            .unwrap_or(0);
                        let label = self
                            .body_labels
                            .get(&path)
                            .and_then(|m| m.get(&self.abc_method))
                            .cloned()
                            .unwrap_or_default();
                        let idx = self.abc_method.min(count.saturating_sub(1));
                        h_flex()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                Button::new("m-prev")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronLeft)
                                    .disabled(idx == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.abc_method = this.abc_method.saturating_sub(1);
                                        cx.notify();
                                    })),
                            )
                            .child(Label::new(if label.is_empty() {
                                format!("method body {} / {}", idx + 1, count)
                            } else {
                                format!("{label}  \u{b7}  {} / {}", idx + 1, count)
                            }))
                            .child(
                                Button::new("m-next")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ChevronRight)
                                    .disabled(idx + 1 >= count)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.abc_method += 1;
                                        cx.notify();
                                    })),
                            )
                    } else {
                        div()
                    };
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .child(nav)
                        .child(
                            TextView::markdown(
                                "pcode",
                                SharedString::from(format!("```text\n{body}\n```")),
                            )
                            .scrollable(true)
                            .flex_1()
                            .min_h_0(),
                        )
                        .into_any_element()
                }
                Err(e) => div()
                    .p_3()
                    .text_color(cx.theme().muted_foreground)
                    .child(e)
                    .into_any_element(),
            },
            DetailTab::Bytes => {
                let dump = detail::hexdump(&tag.body, 4096);
                TextView::markdown("bytes", SharedString::from(format!("```text\n{dump}\n```")))
                    .scrollable(true)
                    .flex_1()
                    .min_h_0()
                    .into_any_element()
            }
        }
    }

    fn render_pcode(&self, tag: &Tag) -> Result<(String, String), String> {
        match tag.code {
            code::DO_ACTION => detail::avm1_pcode(&tag.body).map(|b| (String::new(), b)),
            code::DO_INIT_ACTION => {
                if tag.body.len() <= 2 {
                    return Err("DoInitAction body too short".into());
                }
                detail::avm1_pcode(&tag.body[2..]).map(|b| (String::new(), b))
            }
            code::DO_ABC2 | code::DO_ABC => {
                let path = self.selected_path.clone().unwrap_or_default();
                let abc = self
                    .abc_cache
                    .get(&path)
                    .and_then(|r| r.as_ref().ok())
                    .cloned()
                    .ok_or_else(|| "ABC not available".to_string())?;
                let count = abc.bodies.len();
                if count == 0 {
                    return Ok((String::new(), "(no method bodies)".into()));
                }
                let idx = self.abc_method.min(count - 1);
                let body_text = detail::avm2_pcode(&abc, idx)?;
                Ok((String::new(), body_text))
            }
            _ => Err("this tag has no p-code".into()),
        }
    }

    fn render_field_rows(
        fields: Vec<(String, String)>,
        scroll_value: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let mut content = v_flex().gap_1().p_3();
        for (index, (label, value)) in fields.into_iter().enumerate() {
            // GPUI's default Label ID is its call site. Each row needs its
            // own scope, including when multiple rows are named "Class".
            let value = div().flex_1().min_w_0().child(value);
            let value = if scroll_value {
                value.overflow_x_scrollbar().into_any_element()
            } else {
                value.into_any_element()
            };
            content = content.child(
                h_flex()
                    .gap_3()
                    .child(
                        div().w(rems(11.)).flex_shrink_0().child(
                            Label::new(label).id(("detail-field", index)).text_color(cx.theme().muted_foreground),
                        ),
                    )
                    .child(value),
            );
        }
        content
    }

    fn render_header_overview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(swf) = self.swf.as_ref() else {
            return div().into_any_element();
        };
        let fields = detail::header_fields(swf);
        let content = Self::render_field_rows(fields, false, cx);
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .id("header-scroll")
            .child(content)
            .into_any_element()
    }
}

enum ExportKindSlot {
    Images,
    Shapes,
    Texts,
    Binary,
}

/// Builds one kind checkbox for the export dialog. The dialog builder may
/// re-run, so the current value is read from the workspace each time.
fn kind_checkbox(
    id: &'static str,
    label: &'static str,
    checked: bool,
    slot: ExportKindSlot,
    ws: Entity<Workspace>,
) -> Checkbox {
    Checkbox::new(id)
        .checked(checked)
        .label(label)
        .on_click(move |checked: &bool, _, cx| {
            ws.update(cx, |ws, _| match slot {
                ExportKindSlot::Images => ws.export_kinds.images = *checked,
                ExportKindSlot::Shapes => ws.export_kinds.shapes = *checked,
                ExportKindSlot::Texts => ws.export_kinds.texts = *checked,
                ExportKindSlot::Binary => ws.export_kinds.binary = *checked,
            });
        })
}

/// Collects `(path, code, body)` for every DoABC tag in the timeline.
fn collect_abc(
    timeline: &swfdec_core::Timeline,
    prefix: &str,
    out: &mut impl FnMut(&str, u16, &[u8]),
) {
    for (i, tag) in timeline.tags.iter().enumerate() {
        let is_abc = matches!(tag.code, code::DO_ABC | code::DO_ABC2);
        if !is_abc && tag.sprite.is_none() {
            continue;
        }
        let path = if prefix.is_empty() {
            i.to_string()
        } else {
            format!("{prefix}/{i}")
        };
        if is_abc {
            out(&path, tag.code, &tag.body);
        }
        if let Some(sprite) = &tag.sprite {
            collect_abc(sprite, &path, out);
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let loading = matches!(self.load_state, LoadState::Loading);
        let load_error = match &self.load_state {
            LoadState::Failed(e) => Some(e.clone()),
            _ => None,
        };
        let warnings = self.swf.as_ref().map(|s| s.warnings.len()).unwrap_or(0);
        let compression = self
            .swf
            .as_ref()
            .map(|s| format!("{:?}", s.header.compression))
            .unwrap_or_default();
        let frames = self.swf.as_ref().map(|s| s.frame_count).unwrap_or(0);
        let version = self.swf.as_ref().map(|s| s.header.version).unwrap_or(0);

        let left_status: SharedString = match &load_error {
            Some(e) => format!("Open failed: {e}").into(),
            None => self.status.clone().map(|(m, _)| m).unwrap_or_else(|| {
                if self.swf.is_some() {
                    format!("v{version} · {compression} · {frames} frames").into()
                } else {
                    "Ready".into()
                }
            }),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(TitleBar::new().child(
                h_flex().gap_2().child(
                    Label::new("Trove SWF Inspector").text_color(cx.theme().muted_foreground),
                ),
            ))
            .child(self.render_toolbar(cx))
            .child(if loading {
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(Spinner::new())
                    .child(Label::new("Parsing…"))
                    .into_any_element()
            } else {
                h_resizable("main")
                    .with_state(&self.resizable)
                    .child(
                        resizable_panel()
                            .size(px(340.))
                            .size_range(px(220.)..px(620.))
                            .child(self.render_tree_panel(cx)),
                    )
                    .child(resizable_panel().child(if self.source_selected.is_some() {
                        self.render_source_file(cx)
                    } else {
                        self.render_detail_panel(cx).into_any_element()
                    }))
                    .into_any_element()
            })
            .child(StatusBar::new().left(left_status).right(if warnings > 0 {
                SharedString::from(format!("{warnings} warning(s)"))
            } else {
                SharedString::from(String::new())
            }))
    }
}

#[cfg(all(test, windows))]
mod windows_accessibility_tests {
    use super::*;
    use gpui_kit::{application, init, open_window, WindowOptions};
    use std::{cell::Cell, rc::Rc, time::Duration};

    #[test]
    #[ignore = "requires a Windows UI Automation client and FD_CHAT_SWF"]
    fn overview_redraw_with_accessibility() {
        let path = PathBuf::from(std::env::var_os("FD_CHAT_SWF").expect("set FD_CHAT_SWF"));
        let swf = Arc::new(Swf::parse(&std::fs::read(&path).unwrap()).unwrap());
        let (abc_index, _) = swf.timeline.tags.iter().enumerate()
            .find(|(_, tag)| matches!(tag.code, code::DO_ABC | code::DO_ABC2)).unwrap();
        let abc_path = abc_index.to_string();
        let done = Rc::new(Cell::new(false));
        let result = done.clone();
        application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
            init(cx);
            let (window, view) = open_window(
                WindowOptions { show: false, focus: false, ..Default::default() },
                cx,
                |window, cx| cx.new(|cx| {
                    let mut view = Workspace::new(window, cx);
                    view.as3_engine = As3Engine::Fd;
                    view.load_path(path, window, cx);
                    view
                }),
            ).unwrap();
            cx.spawn(async move |cx| {
                for _ in 0..40 {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let active = window.update(cx, |_, window, cx| {
                        window.draw(cx).clear(cx);
                        window.is_a11y_active()
                    }).unwrap();
                    if !active { continue; }
                    let loaded = view.update(cx, |view, cx| {
                        if !matches!(view.load_state, LoadState::Loaded) { return false; }
                        assert!(view.abc_cache[&abc_path].is_ok());
                        assert!(view.scripts[&abc_path].len() > 1);
                        view.selected_path = Some("hdr".into());
                        cx.notify();
                        true
                    });
                    if !loaded { continue; }
                    window.update(cx, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                    view.update(cx, |view, cx| {
                        view.selected_path = Some(abc_path.clone());
                        view.active_tab = DetailTab::Overview;
                        cx.notify();
                    });
                    window.update(cx, |_, window, cx| {
                        window.draw(cx).clear(cx);
                        assert!(window.is_a11y_active());
                    }).unwrap();
                    eprintln!("AccessKit active: file header and DoABC overview rendered");
                    view.update(cx, |view, cx| {
                        let script = view.tag_items.iter().find(|item| item.id.as_ref() == SCRIPT_CATEGORY).unwrap();
                        let source = script.children.iter().find(|item| item.id.as_ref() == AS3_BRANCH).unwrap();
                        assert!(script.children.iter().any(|item| item.id.as_ref() == format!("t:{abc_path}")));
                        script.clone().expanded(true);
                        source.clone().expanded(true);
                        view.refresh_source_tree(false, cx);
                        view.tree.update(cx, |tree, cx| cx.emit(TreeEvent::Expanded(AS3_BRANCH.into())));
                    });
                    let mut file_index = None;
                    for _ in 0..140 {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        file_index = window.update(cx, |_, window, cx| view.update(cx, |view, cx| {
                            let catalog = view.source_catalog.as_ref()?;
                            assert!(catalog.files.iter().any(|file| file.path == "mx/core/mx_internal.as"));
                            assert_eq!(catalog.files.len(), 133);
                            let index = catalog.files.iter().position(|file| file.path == "fl/managers/StyleManager.as").expect("StyleManager source path");
                            assert!(view.source_cache.is_empty());
                            assert!(view.source_inflight.is_none());
                            view.source_filter.update(cx, |input, cx| input.set_value("fl.managers.StyleManager", window, cx));
                            view.refresh_source_tree(true, cx);
                            view.tree.update(cx, |tree, cx| {
                                let id = SharedString::from(format!("as3-file:{index}"));
                                let row = tree.index_of(&id).expect("filter expands parent packages");
                                assert!(tree.index_of(&AS3_BRANCH.into()).unwrap() < row);
                                tree.set_selected_index(Some(row), cx);
                            });
                            Some(index)
                        })).unwrap();
                        if file_index.is_some() { break; }
                    }
                    if let Some(index) = file_index {
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        for _ in 0..100 {
                            let ready = view.update(cx, |view, _| {
                                assert_eq!(view.source_selected, Some(index));
                                let Some(source) = view.selected_source_key().and_then(|key| view.source_cache.get(&key)) else { return false };
                                assert!(source.as_ref().unwrap().raw.contains("new StyleManager()"));
                                assert_eq!(view.source_cache.len(), 1);
                                true
                            });
                            if ready { break; }
                            cx.background_executor().timer(Duration::from_millis(50)).await;
                        }
                        view.update(cx, |view, _| assert!(view.selected_source_key().is_some_and(|key| view.source_cache.contains_key(&key))));
                        window.update(cx, |_, window, cx| {
                            window.draw(cx).clear(cx);
                            assert!(window.is_a11y_active());
                        }).unwrap();
                        view.update(cx, |view, cx| {
                            view.tree.update(cx, |tree, cx| {
                                let row = tree.index_of(&format!("t:{abc_path}").into()).unwrap();
                                tree.set_selected_index(Some(row), cx);
                            });
                        });
                        cx.background_executor().timer(Duration::from_millis(100)).await;
                        view.update(cx, |view, _| {
                            assert!(view.source_selected.is_none());
                            assert_eq!(view.selected_path.as_deref(), Some(abc_path.as_str()));
                            let classes = &view.scripts[abc_path.as_str()];
                            let class = classes.iter().find(|class| class.name == "StyleManager").unwrap().index;
                            view.selected_class_ix.insert(abc_path.clone(), class);
                            view.active_tab = DetailTab::Source;
                            let key = view.selected_source_key().unwrap();
                            assert_eq!(key.1, "fl/managers/StyleManager.as");
                            assert!(view.source_cache.contains_key(&key));
                            assert!(view.source_inflight.is_none(), "DoABC reuses the browser preview");
                        });
                        window.update(cx, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                        view.update(cx, |view, _| assert_eq!(view.source_cache.len(), 1));
                        eprintln!("AccessKit active: AS3 source tree, file preview, and tag selection verified");
                        // Select a real image through the same tree used by a click.
                        let bitmap_path = view.update(cx, |view, cx| {
                            let path = view.swf.as_ref().unwrap().timeline.tags.iter().position(|tag|
                                swfdec_core::images::IMAGE_TAG_CODES.contains(&tag.code)).unwrap().to_string();
                            view.tree.update(cx, |tree, cx| {
                                let id = SharedString::from(format!("t:{path}"));
                                tree.reveal_item(&id, gpui_kit::ScrollStrategy::Top, cx);
                                let row = tree.index_of(&id).expect("bitmap row");
                                tree.set_selected_index(Some(row), cx);
                            });
                            path
                        });
                        let mut painted = false;
                        for _ in 0..70 {
                            cx.background_executor().timer(Duration::from_millis(50)).await;
                            window.update(cx, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                            painted = view.update(cx, |view, _| {
                                assert_eq!(view.selected_path.as_deref(), Some(bitmap_path.as_str()));
                                assert!(view.active_tab == DetailTab::Preview);
                                view.preview_cache.get(&(bitmap_path.clone(), 0, false))
                                    .is_some_and(|p| p.as_ref().unwrap().image.is_some())
                            });
                            if painted { break; }
                        }
                        assert!(painted, "preview raster reached the workspace");
                        eprintln!("AccessKit active: image tag displays a bitmap in the Preview tab");
                        // Play from an explicitly selected main-timeline frame, then pause
                        // and verify that a late raster or timer tick cannot advance it.
                        let (root_path, sprite_path, nested_path) = view.update(cx, |view, _| {
                            let movie = view.swf.as_ref().unwrap();
                            let root = movie.timeline.tags.iter().enumerate()
                                .filter(|(_, tag)| tag.code == code::SHOW_FRAME).nth(1).unwrap().0;
                            let (sprite, tag) = movie.timeline.tags.iter().enumerate().find(|(_, tag)|
                                tag.sprite.as_ref().is_some_and(|tl| preview::frame_count(tl) > 1)).unwrap();
                            let nested = tag.sprite.as_ref().unwrap().tags.iter().enumerate()
                                .filter(|(_, tag)| tag.code == code::SHOW_FRAME).nth(1).unwrap().0;
                            (root.to_string(), sprite.to_string(), format!("{sprite}/{nested}"))
                        });
                        for (path, start) in [(root_path, 1), (sprite_path, 0), (nested_path, 1)] {
                            view.update(cx, |view, cx| {
                                view.tree.update(cx, |tree, cx| {
                                    let id = SharedString::from(format!("t:{path}"));
                                    tree.reveal_item(&id, gpui_kit::ScrollStrategy::Top, cx);
                                    let row = tree.index_of(&id).expect("timeline row");
                                    tree.set_selected_index(Some(row), cx);
                                });
                            });
                            cx.background_executor().timer(Duration::from_millis(50)).await;
                            let total = view.update(cx, |view, cx| {
                                assert_eq!(view.selected_path.as_deref(), Some(path.as_str()));
                                assert_eq!(view.preview_frame, start);
                                let total = view.preview_total_frames.unwrap();
                                view.toggle_preview_playback(cx);
                                assert!(view.preview_playing);
                                total
                            });
                            let mut stopped = None;
                            for _ in 0..170 {
                                cx.background_executor().timer(Duration::from_millis(45)).await;
                                window.update(cx, |_, window, cx| window.draw(cx).clear(cx)).unwrap();
                                stopped = view.update(cx, |view, cx| {
                                    if view.preview_frame == start || !view.preview_cache.contains_key(&(path.clone(), (start + 1) % total, false)) {
                                        return None;
                                    }
                                    view.toggle_preview_playback(cx);
                                    assert!(!view.preview_playing);
                                    Some(view.preview_frame)
                                });
                                if stopped.is_some() { break; }
                            }
                            let stopped = stopped.unwrap_or_else(|| view.update(cx, |view, _| {
                                let state: Vec<_> = view.preview_cache.iter().filter(|(key, _)| key.0 == path)
                                    .map(|(key, result)| (key.1, result.as_ref().map(|_| "ok"))).collect();
                                panic!("Timeline {path}: frame {} from {start}, playing {}, job {}, cache {state:?}",
                                    view.preview_frame, view.preview_playing, view.preview_job);
                            }));
                            cx.background_executor().timer(Duration::from_millis(150)).await;
                            view.update(cx, |view, _| {
                                assert_eq!(view.preview_frame, stopped);
                                assert!(!view.preview_playing);
                                if path.contains('/') {
                                    let normal = view.preview_key().unwrap();
                                    assert!(!normal.2);
                                    view.preview_large = true;
                                    let enlarged = view.preview_key().unwrap();
                                    assert!(enlarged.2);
                                    assert_eq!((&enlarged.0, enlarged.1), (&normal.0, normal.1));
                                    view.preview_large = false;
                                }
                            });
                        }
                        eprintln!("AccessKit active: main timeline, sprite, and nested frame playback/pause verified");
                        result.set(true);
                    }
                    break;
                }
                cx.update(|cx| cx.quit());
            }).detach();
        });
        assert!(done.get(), "AccessKit or AS3 browser verification did not complete");
    }
}
