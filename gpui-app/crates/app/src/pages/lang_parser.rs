//! 语言解析页：桌面级紧凑主从工作区。
//!
//! - 顶部标题栏右侧集成「导出 JSON」与「JSON 打包」次级命令，保持源路径栏简洁
//! - 支持一键点击游戏内已安装语言、选择目录 / `.binfab` 文件（选完即解析）或直接拖入窗口
//! - 主工作区采用单一圆角容器内的单线分割（左文件栏 + 右键值表），两侧均为 `v_virtual_list`
//!   预估行高虚拟滚动，无双层边框与冗余留白

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::{VirtualListScrollHandle, h_flex, v_flex, v_virtual_list};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::Size;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    WeakEntity, Window, div,
    px,
};
use trovepal_core::game_binfab::{self, LoadedLanguage};
use trovepal_core::{dialog, i18n};

use crate::overlay::Tone;
use crate::pages::{open_dir_in_explorer, page_header_with_actions, stagger};
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind};

const FILE_ROW_H: f32 = 30.;
const LINE_H: f32 = 20.;
const ROW_PAD_V: f32 = 16.;
const SCROLL_STRIP_W: f32 = 14.;
const KEY_COL_W: f32 = 260.;
/// 除 Value 列外的固定水平占用（侧边栏 224 + 页边距 56 + 左文件栏 248 + 键值列间距/内边距/滚动条 60 + Key 列）
const FIXED_OVERHEAD_W: f32 = 224. + 56. + 248. + 60. + KEY_COL_W;

/// 按 UTF-8 显示宽度估算换行数（CJK/全角按 2 列算，ASCII 按 1 列算）。
fn estimate_lines(text: &str, cols: usize) -> usize {
    let cols = cols.max(12);
    let mut lines = 0usize;
    for part in text.split('\n') {
        let mut width = 0usize;
        for ch in part.chars() {
            if ch == '\r' {
                continue;
            }
            width += if ch.is_ascii() { 1 } else { 2 };
        }
        lines += width.max(1).div_ceil(cols);
    }
    lines.max(1)
}

/// 估算单条语言 KV 行的渲染高度（结合当前窗口宽度动态计算 Value 列折行，配合显式 `line_height` 防止重叠）。
fn estimate_entry_height(key: &str, value: &str, val_cols: usize) -> f32 {
    let k_lines = estimate_lines(key, 32);
    let v_lines = estimate_lines(value, val_cols);
    let lines = k_lines.max(v_lines).clamp(1, 32);
    ROW_PAD_V + (lines as f32) * LINE_H
}

pub(crate) struct LangParserPage {
    host: Option<WeakEntity<AppShell>>,
    tasks: Vec<Task<()>>,
    pub path_input: Entity<InputState>,
    pub search_input: Entity<InputState>,
    pub file_filter: Entity<InputState>,
    pub busy: bool,
    pub loaded: Option<LoadedLanguage>,
    /// 当前已加载的源路径（用于高亮对应的语言快捷按钮，未加载前保持 None）
    pub loaded_path: Option<String>,
    /// `None` 表示「全部文件」；`Some(idx)` 表示选中的 `loaded.files[idx]`
    pub selected_file: Option<usize>,
    pub available_langs: Vec<(String, PathBuf)>,
    pub files_scroll: VirtualListScrollHandle,
    pub rows_scroll: VirtualListScrollHandle,
    /// 数据版本 + 过滤条件缓存，避免滚动帧重复筛选和重算高度
    data_rev: u64,
    files_cache_key: (u64, String),
    cached_files: Rc<Vec<Option<usize>>>,
    cached_file_sizes: Rc<Vec<Size<gpui_kit::Pixels>>>,
    rows_cache_key: (u64, Option<usize>, String, usize),
    cached_rows: Rc<Vec<(usize, usize)>>,
    cached_row_sizes: Rc<Vec<Size<gpui_kit::Pixels>>>,
    defaults_applied: bool,
    _subs: Vec<Subscription>,
}

impl LangParserPage {
    pub(crate) fn new(
        host: WeakEntity<AppShell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(Some(host), window, cx)
    }

    fn new_inner(
        host: Option<WeakEntity<AppShell>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let path_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::pages::t_shared("langparser.pathPh"))
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::pages::t_shared("langparser.searchPh"))
        });
        let file_filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::pages::t_shared("langparser.fileFilterPh"))
        });

        let s1 = cx.subscribe_in(&search_input, window, |_, _, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let s2 = cx.subscribe_in(&file_filter, window, |_, _, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });

        let mut page = Self {
            host,
            tasks: Vec::new(),
            path_input,
            search_input,
            file_filter,
            busy: false,
            loaded: None,
            loaded_path: None,
            selected_file: None,
            available_langs: Vec::new(),
            files_scroll: VirtualListScrollHandle::new(),
            rows_scroll: VirtualListScrollHandle::new(),
            data_rev: 0,
            files_cache_key: (u64::MAX, String::new()),
            cached_files: Rc::new(Vec::new()),
            cached_file_sizes: Rc::new(Vec::new()),
            rows_cache_key: (u64::MAX, None, String::new(), 0),
            cached_rows: Rc::new(Vec::new()),
            cached_row_sizes: Rc::new(Vec::new()),
            defaults_applied: false,
            _subs: vec![s1, s2],
        };
        page.ensure_lang_parser_defaults(window, cx);
        page
    }

    fn push_task(&mut self, task: Task<()>) {
        self.tasks.retain(|t| !t.is_ready());
        self.tasks.push(task);
    }

    fn palette(&self, cx: &Context<Self>) -> Palette {
        self.host
            .as_ref()
            .and_then(|h| h.read_with(cx, |s, _| s.palette()).ok())
            .unwrap_or_else(|| crate::theme::palette(crate::theme::Skin::Refined, true))
    }

    fn configured_game_dir(&self, cx: &Context<Self>) -> Option<PathBuf> {
        self.host
            .as_ref()
            .and_then(|h| h.read_with(cx, |s, _| s.configured_game_dir()).ok())
            .flatten()
    }

    fn push_toast(&self, msg: String, tone: Tone, cx: &mut Context<Self>) {
        if let Some(h) = &self.host {
            let _ = h.update(cx, |s, cx| s.push_toast(msg, tone, cx));
        }
    }

    /// 切换界面语言时刷新常驻输入框占位符。
    pub(crate) fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::pages::t_shared;
        self.path_input
            .update(cx, |s, cx| s.set_placeholder(t_shared("langparser.pathPh"), window, cx));
        self.search_input
            .update(cx, |s, cx| s.set_placeholder(t_shared("langparser.searchPh"), window, cx));
        self.file_filter
            .update(cx, |s, cx| s.set_placeholder(t_shared("langparser.fileFilterPh"), window, cx));
    }
}

fn card(p: &Palette) -> Div {
    let mut c = v_flex()
        .rounded(p.radius())
        .bg(p.panel)
        .border_1()
        .border_color(p.line);
    if p.is_prism() {
        c = c
            .border_2()
            .border_color(p.line2)
            .shadow(widgets::hard_shadow(p, 3.));
    }
    c
}

impl LangParserPage {
    /// 刷新左右两个 `v_virtual_list` 的索引与预估高度缓存。
    pub(crate) fn refresh_lang_parser_cache(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(loaded) = &self.loaded else {
            return;
        };

        let fq = self
            
            .file_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let fkey = (self.data_rev, fq);
        if self.files_cache_key != fkey {
            let mut items: Vec<Option<usize>> = Vec::with_capacity(loaded.files.len() + 1);
            items.push(None); // 「全部文件」
            for (i, f) in loaded.files.iter().enumerate() {
                if fkey.1.is_empty() || f.name.to_lowercase().contains(fkey.1.as_str()) {
                    items.push(Some(i));
                }
            }
            let sizes = vec![Size::new(px(0.), px(FILE_ROW_H)); items.len()];
            self
                .files_scroll
                .set_offset(gpui_kit::point(px(0.), px(0.)));
            self.files_cache_key = fkey;
            self.cached_files = Rc::new(items);
            self.cached_file_sizes = Rc::new(sizes);
        }

        let win_w: f32 = window.viewport_size().width.into();
        let val_px = (win_w - FIXED_OVERHEAD_W).max(160.);
        // 12.5px 字体下每列（半角）约 7.4px（含折行安全余量），按 2 列步进量化避免拖拽窗口抖动
        let val_cols = (((val_px / 7.4) as usize).max(18) / 2) * 2;

        let q = self
            
            .search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let rkey = (self.data_rev, self.selected_file, q, val_cols);
        if self.rows_cache_key != rkey {
            let content_changed = self.rows_cache_key.0 != rkey.0
                || self.rows_cache_key.1 != rkey.1
                || self.rows_cache_key.2 != rkey.2;
            let mut rows = Vec::new();
            let mut sizes = Vec::new();
            let (_, sel, ref entry_q, cols) = rkey;
            let range: Vec<usize> = match sel {
                Some(idx) if idx < loaded.files.len() => vec![idx],
                _ => (0..loaded.files.len()).collect(),
            };
            for fi in range {
                for (ei, e) in loaded.files[fi].entries.iter().enumerate() {
                    if !entry_q.is_empty()
                        && !e.key.to_lowercase().contains(entry_q.as_str())
                        && !e.value.to_lowercase().contains(entry_q.as_str())
                    {
                        continue;
                    }
                    rows.push((fi, ei));
                    sizes.push(Size::new(
                        px(0.),
                        px(estimate_entry_height(&e.key, &e.value, cols)),
                    ));
                }
            }
            if content_changed {
                self
                    .rows_scroll
                    .set_offset(gpui_kit::point(px(0.), px(0.)));
            }
            self.rows_cache_key = rkey;
            self.cached_rows = Rc::new(rows);
            self.cached_row_sizes = Rc::new(sizes);
        }
    }

    /// 扫描游戏内已安装的语言目录快捷项（不自动选中或触发解析）。
    pub(crate) fn ensure_lang_parser_defaults(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.defaults_applied {
            return;
        }
        let Some(game_dir) = self.configured_game_dir(cx) else {
            return;
        };
        let langs_root = game_dir.join("languages");
        let mut langs = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&langs_root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    let has_tfi = p.join("index.tfi").is_file();
                    let has_binfab = std::fs::read_dir(&p)
                        .ok()
                        .map(|mut r| {
                            r.any(|e| {
                                e.ok()
                                    .map(|x| {
                                        x.path()
                                            .extension()
                                            .and_then(|ext| ext.to_str())
                                            .map(|ext| ext.eq_ignore_ascii_case("binfab"))
                                            .unwrap_or(false)
                                    })
                                    .unwrap_or(false)
                            })
                        })
                        .unwrap_or(false);
                    if has_tfi || has_binfab {
                        let name = ent.file_name().to_string_lossy().to_string();
                        langs.push((name, p));
                    }
                }
            }
        }
        langs.sort_by(|a, b| a.0.cmp(&b.0));

        self.available_langs = langs;
        self.defaults_applied = true;
    }

    /// 处理拖入语言解析页的目录、`index.tfi` 或 `.binfab` 文件并立即解析。
    pub(crate) fn lang_parser_handle_drop(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(first) = paths.into_iter().next() else {
            return;
        };
        // 若拖入的是 index.tfi 或 archive*.tfa，则取其所在目录
        let target = if first.is_file() {
            let ext = first
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if ext == "tfi" || ext == "tfa" {
                first.parent().map(PathBuf::from).unwrap_or(first)
            } else {
                first
            }
        } else {
            first
        };
        let s = target.to_string_lossy().to_string();
        self
            .path_input
            .update(cx, |st, cx| st.set_value(&s, window, cx));
        self.run_lang_parser_load(cx);
    }

    fn lang_parser_pick_dir_and_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = i18n::t("langparser.openDir");
        let owner = trovepal_core::tray::main_window_handle();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { dialog::pick_folder(&title, owner) })
                .await;
            if let Ok(Some(path)) = picked {
                let _ = weak.update_in(cx, |this, window, cx| {
                    this
                        .path_input
                        .update(cx, |s, cx| s.set_value(&path, window, cx));
                    this.run_lang_parser_load(cx);
                });
            }
        });
        self.push_task(task);
    }

    fn lang_parser_pick_file_and_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = i18n::t("langparser.openFile");
        let task = cx.spawn_in(window, async move |weak, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { dialog::open_file(&title, &[("BinFab", "*.binfab")]) })
                .await;
            if let Ok(Some(path)) = picked {
                let _ = weak.update_in(cx, |this, window, cx| {
                    this
                        .path_input
                        .update(cx, |s, cx| s.set_value(&path, window, cx));
                    this.run_lang_parser_load(cx);
                });
            }
        });
        self.push_task(task);
    }

    fn lang_parser_clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.loaded = None;
        self.loaded_path = None;
        self.selected_file = None;
        self.data_rev += 1;
        self
            .path_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self
            .search_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self
            .file_filter
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn page_lang_parser(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette(cx);
        let busy = self.busy;
        let path_input = self.path_input.clone();
        let has_content = self.loaded.is_some()
            || !path_input.read(cx).value().trim().is_empty();

        // 顶部标题栏右侧：次级命令（导出 JSON / JSON 打包）
        let header_actions = h_flex()
            .items_center()
            .gap(px(8.))
            .child(
                widgets::button("lp-export-json")
                    .label(i18n::t("langparser.exportJson"))
                    .icon("download")
                    .small()
                    .disabled(busy || self.loaded.is_none())
                    .render(&p)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_lang_parser_export_json(window, cx);
                    })),
            )
            .child(
                widgets::button("lp-pack-json")
                    .label(i18n::t("langparser.packJson"))
                    .icon("upload")
                    .small()
                    .disabled(busy)
                    .render(&p)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_lang_parser_pack_json(window, cx);
                    })),
            );

        // 紧凑源路径与快捷语言条
        let source_bar = card(&p)
            .w_full()
            .flex_none()
            .p(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&path_input)))
                    .child(
                        widgets::button("lp-open-dir")
                            .label(i18n::t("langparser.openDir"))
                            .icon("folder")
                            .small()
                            .disabled(busy)
                            .render(&p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lang_parser_pick_dir_and_load(window, cx);
                            })),
                    )
                    .child(
                        widgets::button("lp-open-file")
                            .label(i18n::t("langparser.openFile"))
                            .icon("box")
                            .small()
                            .disabled(busy)
                            .render(&p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lang_parser_pick_file_and_load(window, cx);
                            })),
                    )
                    .child(
                        widgets::button("lp-load-btn")
                            .label(i18n::t(if busy {
                                "langparser.loading"
                            } else {
                                "langparser.load"
                            }))
                            .icon("refresh")
                            .kind(BtnKind::Primary)
                            .small()
                            .busy(busy)
                            .disabled(busy)
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_lang_parser_load(cx))),
                    )
                    .when(has_content, |el| {
                        el.child(
                            widgets::button("lp-clear-btn")
                                .label(i18n::t("langparser.clear"))
                                .quiet()
                                .small()
                                .disabled(busy)
                                .render(&p)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.lang_parser_clear(window, cx);
                                })),
                        )
                    }),
            )
            .when(!self.available_langs.is_empty(), |el| {
                let current = self.loaded_path.as_deref().unwrap_or("");
                el.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(widgets::W550)
                                .text_color(p.ink3)
                                .pr(px(2.))
                                .child(i18n::t("langparser.quickLangs")),
                        )
                        .children(self.available_langs.iter().enumerate().map(
                            |(idx, (name, dir))| {
                                let dir_str = dir.to_string_lossy().to_string();
                                let active = !current.is_empty()
                                    && current.eq_ignore_ascii_case(&dir_str);
                                let pi = path_input.clone();
                                let d = dir_str.clone();
                                widgets::button(gpui_kit::ElementId::NamedInteger(
                                    "lp-quick-lang".into(),
                                    idx as u64,
                                ))
                                .label(name.clone())
                                .kind(if active {
                                    BtnKind::Primary
                                } else {
                                    BtnKind::Default
                                })
                                .small()
                                .disabled(busy)
                                .render(&p)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    pi.update(cx, |s, cx| s.set_value(&d, window, cx));
                                    this.run_lang_parser_load(cx);
                                }))
                            },
                        )),
                )
            });

        let workspace = self.lang_parser_body(&p, busy, cx);

        v_flex()
            .w_full()
            .h_full()
            .px(px(28.))
            .pt(px(20.))
            .pb(px(18.))
            .gap(px(12.))
            .child(stagger(
                "langparser",
                0,
                page_header_with_actions(
                    &p,
                    i18n::t("langparser.title"),
                    i18n::t("langparser.subtitle"),
                    "tools",
                    Some(header_actions.into_any_element()),
                ),
            ))
            .child(stagger("langparser", 1, source_bar))
            .child(div().flex_1().min_h_0().w_full().child(workspace))
    }

    /// 统一主从工作区：单外框 + 单线分割（左文件目录栏 / 右词条键值表）。
    fn lang_parser_body(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let Some(loaded) = &self.loaded else {
            return card(p)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(widgets::icon("infoCircle", !p.is_prism(), 28.).text_color(p.ink3))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.ink2)
                        .child(i18n::t("langparser.empty")),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .pt(px(4.))
                        .child(
                            widgets::button("lp-empty-dir")
                                .label(i18n::t("langparser.openDir"))
                                .icon("folder")
                                .small()
                                .disabled(busy)
                                .render(p)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.lang_parser_pick_dir_and_load(window, cx);
                                })),
                        )
                        .child(
                            widgets::button("lp-empty-file")
                                .label(i18n::t("langparser.openFile"))
                                .icon("box")
                                .small()
                                .disabled(busy)
                                .render(p)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.lang_parser_pick_file_and_load(window, cx);
                                })),
                        ),
                );
        };

        let files_rc = self.cached_files.clone();
        let file_sizes_rc = self.cached_file_sizes.clone();
        let rows_rc = self.cached_rows.clone();
        let row_sizes_rc = self.cached_row_sizes.clone();
        let total_matched = rows_rc.len();
        let total_files = loaded.files.len();
        let search_non_empty = !self.search_input.read(cx).value().trim().is_empty();
        let p_file = *p;

        // 左侧文件栏（单线右边框，无套娃圆角）
        let left_rail = v_flex()
            .w(px(248.))
            .h_full()
            .flex_none()
            .bg(p.bg)
            .border_r_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(6.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink2)
                            .child(i18n::t("langparser.filesTitle")),
                    )
                    .child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(p.radius_sm())
                            .bg(p.panel)
                            .border_1()
                            .border_color(p.line)
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .child(total_files.to_string()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex_none()
                    .px(px(10.))
                    .pb(px(8.))
                    .child(Input::new(&self.file_filter)),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(6.))
                    .pb(px(6.))
                    .child(
                        div()
                            .size_full()
                            .pr(px(SCROLL_STRIP_W))
                            .child(
                                v_virtual_list(
                                    cx.entity(),
                                    "lp-files-virtual",
                                    file_sizes_rc,
                                    move |this, visible_range, _window, cx| {
                                        let Some(loaded) = &this.loaded else {
                                            return Vec::new();
                                        };
                                        visible_range
                                            .filter_map(|ix| {
                                                let target = files_rc.get(ix).copied()?;
                                                let (label, count) = match target {
                                                    None => (
                                                        i18n::t("langparser.allFiles"),
                                                        loaded.total_entries,
                                                    ),
                                                    Some(fi) => {
                                                        let f = loaded.files.get(fi)?;
                                                        (f.name.clone(), f.entries.len())
                                                    }
                                                };
                                                let active = this.selected_file == target;
                                                let fg = if active {
                                                    p_file.accent_text
                                                } else {
                                                    p_file.ink2
                                                };
                                                Some(
                                                    h_flex()
                                                        .id(gpui_kit::ElementId::NamedInteger(
                                                            "lp-file".into(),
                                                            ix as u64,
                                                        ))
                                                        .w_full()
                                                        .h(px(FILE_ROW_H))
                                                        .items_center()
                                                        .justify_between()
                                                        .gap(px(6.))
                                                        .px(px(8.))
                                                        .rounded(p_file.radius_sm())
                                                        .cursor_pointer()
                                                        .when(active, |el| el.bg(p_file.accent_soft))
                                                        .when(!active, |el| {
                                                            el.hover(|s| s.bg(p_file.hover))
                                                        })
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .text_size(px(12.))
                                                                .font_weight(if active {
                                                                    widgets::W600
                                                                } else {
                                                                    widgets::W400
                                                                })
                                                                .text_color(fg)
                                                                .child(label),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_none()
                                                                .text_size(px(11.))
                                                                .text_color(if active {
                                                                    p_file.accent_text
                                                                } else {
                                                                    p_file.ink3
                                                                })
                                                                .child(count.to_string()),
                                                        )
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.selected_file = target;
                                                            cx.notify();
                                                        })),
                                                )
                                            })
                                            .collect::<Vec<_>>()
                                    },
                                )
                                .track_scroll(&self.files_scroll),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .w(px(SCROLL_STRIP_W))
                            .child(
                                gpui_kit::base::Scrollbar::new(&self.files_scroll)
                                    .id("lp-files-sb")
                                    .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                                    .mode(gpui_kit::base::ScrollbarMode::Always)
                                    .viewport_from_layout()
                                    .styles(|s| {
                                        s.track(|t| t.bg(gpui_kit::transparent_black()))
                                            .track_hover(|t| t.bg(gpui_kit::transparent_black()))
                                            .track_active(|t| t.bg(gpui_kit::transparent_black()))
                                    }),
                            ),
                    ),
            );

        // 右侧词条浏览区
        let p_row = *p;
        let right_pane = v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(p.panel)
            // 顶部搜索与统计栏
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(10.))
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search_input)),
                    )
                    .when(search_non_empty, |el| {
                        el.child(
                            widgets::button("lp-clear-search")
                                .label(i18n::t("langparser.clear"))
                                .quiet()
                                .small()
                                .render(p)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this
                                        .search_input
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(p.radius_sm())
                            .bg(p.bg)
                            .border_1()
                            .border_color(p.line)
                            .text_size(px(11.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink2)
                            .child(loaded.source_kind.to_uppercase()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(p.ink3)
                            .child(i18n::tf(
                                "langparser.entriesCount",
                                &[total_matched.to_string()],
                            )),
                    ),
            )
            // 扁平列头
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .items_center()
                    .px(px(14.))
                    .py(px(6.))
                    .bg(p.bg)
                    .border_b_1()
                    .border_color(p.line)
                    .gap(px(14.))
                    .child(
                        div()
                            .w(px(KEY_COL_W))
                            .flex_none()
                            .text_size(px(11.5))
                            .font_weight(widgets::W600)
                            .text_color(p.ink3)
                            .child(i18n::t("langparser.colKey")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .font_weight(widgets::W600)
                            .text_color(p.ink3)
                            .child(i18n::t("langparser.colValue")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .pr(px(SCROLL_STRIP_W))
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .child(i18n::t("langparser.clickCopyHint")),
                    ),
            )
            .when(total_matched == 0, |el| {
                el.child(
                    div()
                        .flex_1()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("langparser.noMatch")),
                )
            })
            .when(total_matched > 0, |el| {
                el.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .size_full()
                                .pr(px(SCROLL_STRIP_W))
                                .child(
                                    v_virtual_list(
                                        cx.entity(),
                                        "lp-rows-virtual",
                                        row_sizes_rc,
                                        move |this, visible_range, _window, cx| {
                                            let Some(loaded) = &this.loaded else {
                                                return Vec::new();
                                            };
                                            visible_range
                                                .filter_map(|ix| {
                                                    let &(fi, ei) = rows_rc.get(ix)?;
                                                    let entry =
                                                        loaded.files.get(fi)?.entries.get(ei)?;
                                                    let key = entry.key.clone();
                                                    let val = entry.value.clone();
                                                    let k_copy = key.clone();
                                                    let v_copy = val.clone();
                                                    Some(
                                                        h_flex()
                                                            .id(gpui_kit::ElementId::NamedInteger(
                                                                "lp-row".into(),
                                                                ix as u64,
                                                            ))
                                                            .w_full()
                                                            .h_full()
                                                            .overflow_hidden()
                                                            .items_start()
                                                            .gap(px(14.))
                                                            .px(px(14.))
                                                            .py(px(7.))
                                                            .border_b_1()
                                                            .border_color(p_row.line)
                                                            .hover(|s| s.bg(p_row.hover))
                                                            .child(
                                                                div()
                                                                    .id(
                                                                        gpui_kit::ElementId::NamedInteger(
                                                                            "lp-k".into(),
                                                                            ix as u64,
                                                                        ),
                                                                    )
                                                                    .w(px(KEY_COL_W))
                                                                    .flex_none()
                                                                    .overflow_hidden()
                                                                    .cursor_pointer()
                                                                    .text_size(px(12.))
                                                                    .line_height(px(LINE_H))
                                                                    .text_color(p_row.accent_text)
                                                                    .child(key)
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    k_copy.clone(),
                                                                                ),
                                                                            );
                                                                            this.push_toast(
                                                                                i18n::tf(
                                                                                    "langparser.copied",
                                                                                    std::slice::from_ref(&k_copy),
                                                                                ),
                                                                                Tone::Info,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(
                                                                        gpui_kit::ElementId::NamedInteger(
                                                                            "lp-v".into(),
                                                                            ix as u64,
                                                                        ),
                                                                    )
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .cursor_pointer()
                                                                    .text_size(px(12.5))
                                                                    .line_height(px(LINE_H))
                                                                    .text_color(p_row.ink)
                                                                    .child(val)
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    v_copy.clone(),
                                                                                ),
                                                                            );
                                                                            let preview: String =
                                                                                v_copy
                                                                                    .chars()
                                                                                    .take(48)
                                                                                    .collect();
                                                                            this.push_toast(
                                                                                i18n::tf(
                                                                                    "langparser.copied",
                                                                                    &[preview],
                                                                                ),
                                                                                Tone::Info,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            ),
                                                    )
                                                })
                                                .collect::<Vec<_>>()
                                        },
                                    )
                                    .track_scroll(&self.rows_scroll),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(px(SCROLL_STRIP_W))
                                .child(
                                    gpui_kit::base::Scrollbar::new(&self.rows_scroll)
                                        .id("lp-rows-sb")
                                        .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                                        .mode(gpui_kit::base::ScrollbarMode::Always)
                                        .viewport_from_layout()
                                        .styles(|s| {
                                            s.track(|t| t.bg(gpui_kit::transparent_black()))
                                                .track_hover(|t| {
                                                    t.bg(gpui_kit::transparent_black())
                                                })
                                                .track_active(|t| {
                                                    t.bg(gpui_kit::transparent_black())
                                                })
                                        }),
                                ),
                        ),
                )
            });

        card(p)
            .w_full()
            .h_full()
            .overflow_hidden()
            .child(
                h_flex()
                    .w_full()
                    .h_full()
                    .child(left_rail)
                    .child(right_pane),
            )
    }

    fn run_lang_parser_load(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let path_str = self
            
            .path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if path_str.is_empty() {
            self.push_toast(i18n::t("langparser.empty"), Tone::Warn, cx);
            return;
        }
        self.busy = true;
        cx.notify();

        let loaded_key = path_str.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { game_binfab::load_language_source(&PathBuf::from(path_str)) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(loaded) => {
                        let msg = i18n::tf(
                            "langparser.loaded",
                            &[
                                loaded.files.len().to_string(),
                                loaded.total_entries.to_string(),
                            ],
                        );
                        let skipped = loaded.warnings.len();
                        let toast_msg = if skipped > 0 {
                            format!(
                                "{} · {}",
                                msg,
                                i18n::tf("langparser.skipped", &[skipped.to_string()])
                            )
                        } else {
                            msg
                        };
                        this.selected_file = if loaded.files.len() == 1 {
                            Some(0)
                        } else {
                            None
                        };
                        this.loaded = Some(loaded);
                        this.loaded_path = Some(loaded_key);
                        this.data_rev += 1;
                        this.push_toast(
                            toast_msg,
                            if skipped > 0 { Tone::Warn } else { Tone::Success },
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(e, Tone::Danger, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_lang_parser_export_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(loaded) = self.loaded.clone() else {
            self.push_toast(i18n::t("langparser.needLoad"), Tone::Warn, cx);
            return;
        };
        let sel = self.selected_file;
        let out_name = match sel.and_then(|i| loaded.files.get(i)) {
            Some(f) => format!("{}.json", f.name.trim_end_matches(".binfab")),
            None => {
                let stem = self
                    
                    .loaded_path
                    .as_deref()
                    .and_then(|p| {
                        PathBuf::from(p)
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "export".to_string());
                format!("{stem}.json")
            }
        };
        let owner = trovepal_core::tray::main_window_handle();
        let title = i18n::t("langparser.exportJson");
        self.busy = true;
        cx.notify();

        let task = cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let Some(dir) = dialog::pick_folder(&title, owner)? else {
                        return Ok::<_, String>(None);
                    };
                    let mut map = std::collections::BTreeMap::new();
                    let mut total_entries = 0usize;
                    let files: Vec<_> = match sel.and_then(|i| loaded.files.get(i)) {
                        Some(f) => vec![f],
                        None => loaded.files.iter().collect(),
                    };
                    for f in &files {
                        let mut kv = std::collections::BTreeMap::new();
                        for e in &f.entries {
                            kv.insert(e.key.clone(), e.value.clone());
                            total_entries += 1;
                        }
                        map.insert(f.name.clone(), kv);
                    }
                    let out_dir = PathBuf::from(&dir);
                    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
                    let out_file = out_dir.join(out_name);
                    let json = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
                    std::fs::write(&out_file, json).map_err(|e| e.to_string())?;
                    Ok(Some((
                        files.len(),
                        total_entries,
                        dir,
                        out_file.to_string_lossy().to_string(),
                    )))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Some((fc, ec, dir, path))) => {
                        open_dir_in_explorer(&dir);
                        this.push_toast(
                            i18n::tf(
                                "langparser.exportDone",
                                &[fc.to_string(), ec.to_string(), path],
                            ),
                            Tone::Success,
                            cx,
                        );
                    }
                    Ok(None) => {}
                    Err(e) => this.push_toast(e, Tone::Danger, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_lang_parser_pack_json(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let owner = trovepal_core::tray::main_window_handle();
        let file_title = i18n::t("langparser.packJson");
        let dir_title = i18n::t("tools.outputDir");
        self.busy = true;
        cx.notify();

        let task = cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let Some(json_path) =
                        dialog::open_file(&file_title, &[("JSON", "*.json")])?
                    else {
                        return Ok::<_, String>(None);
                    };
                    let Some(out_dir) = dialog::pick_folder(&dir_title, owner)? else {
                        return Ok::<_, String>(None);
                    };
                    let sum = game_binfab::pack_json_to_binfab(
                        &PathBuf::from(json_path),
                        &PathBuf::from(&out_dir),
                    )?;
                    Ok(Some((sum, out_dir)))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Some((sum, out_dir))) => {
                        open_dir_in_explorer(&out_dir);
                        this.push_toast(
                            i18n::tf(
                                "tools.binfabPackDone",
                                &[sum.files.to_string(), sum.entries.to_string()],
                            ),
                            Tone::Success,
                            cx,
                        );
                    }
                    Ok(None) => {}
                    Err(e) => this.push_toast(e, Tone::Danger, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }
}

impl Render for LangParserPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_lang_parser_cache(window, cx);
        self.page_lang_parser(window, cx)
    }
}
