//! 语言解析页：直接读取游戏语言目录（TFA `index.tfi`/`archiveN.tfa`）、
//! `.binfab` 目录或单个 `.binfab` 文件，两侧均使用 GPUI Kit `v_virtual_list`
//! 预先按内容计算每行高度，滚动条从头到尾稳定不跳、支持多行文本完整显示。

use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::{VirtualListScrollHandle, h_flex, v_flex, v_virtual_list};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::Size;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Subscription, Window, div,
    px,
};
use trovepal_core::game_binfab::{self, LoadedLanguage};
use trovepal_core::{dialog, i18n};

use crate::overlay::Tone;
use crate::pages::{page_header, stagger};
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind};

const FILE_ROW_H: f32 = 30.;
const LINE_H: f32 = 19.;
const ROW_PAD_V: f32 = 14.;
const SCROLL_STRIP_W: f32 = 14.;

/// 按 UTF-8 显示宽度估算换行数（CJK/全角按 2 列算，ASCII 按 1 列算）。
fn estimate_lines(text: &str, cols: usize) -> usize {
    let cols = cols.max(12);
    let mut lines = 0usize;
    for part in text.split('\n') {
        let mut width = 0usize;
        for ch in part.chars() {
            width += if ch.is_ascii() { 1 } else { 2 };
        }
        lines += width.max(1).div_ceil(cols);
    }
    lines.max(1)
}

/// 估算单条语言 KV 行的渲染高度（给 `v_virtual_list` 预分配精确稳定高度）。
fn estimate_entry_height(key: &str, value: &str) -> f32 {
    let k_lines = estimate_lines(key, 32);
    let v_lines = estimate_lines(value, 60);
    let lines = k_lines.max(v_lines).clamp(1, 12);
    ROW_PAD_V + (lines as f32) * LINE_H
}

pub(crate) struct LangParserUiState {
    pub path_input: Entity<InputState>,
    pub search_input: Entity<InputState>,
    pub file_filter: Entity<InputState>,
    pub busy: bool,
    pub loaded: Option<LoadedLanguage>,
    /// 当前已加载的源路径（用于高亮对应的语言快捷按钮）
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
    rows_cache_key: (u64, Option<usize>, String),
    cached_rows: Rc<Vec<(usize, usize)>>,
    cached_row_sizes: Rc<Vec<Size<gpui_kit::Pixels>>>,
    defaults_applied: bool,
    _subs: Vec<Subscription>,
}

impl LangParserUiState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("langparser.pathPh")));
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("langparser.searchPh")));
        let file_filter = cx
            .new(|cx| InputState::new(window, cx).placeholder(i18n::t("langparser.fileFilterPh")));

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

        Self {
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
            rows_cache_key: (u64::MAX, None, String::new()),
            cached_rows: Rc::new(Vec::new()),
            cached_row_sizes: Rc::new(Vec::new()),
            defaults_applied: false,
            _subs: vec![s1, s2],
        }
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

impl AppShell {
    /// 刷新左右两个 `v_virtual_list` 的索引与预估高度缓存。
    pub(crate) fn refresh_lang_parser_cache(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &self.lang_parser.loaded else {
            return;
        };

        let fq = self
            .lang_parser
            .file_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let fkey = (self.lang_parser.data_rev, fq);
        if self.lang_parser.files_cache_key != fkey {
            let mut items: Vec<Option<usize>> = Vec::with_capacity(loaded.files.len() + 1);
            items.push(None); // 「全部文件」
            for (i, f) in loaded.files.iter().enumerate() {
                if fkey.1.is_empty() || f.name.to_lowercase().contains(fkey.1.as_str()) {
                    items.push(Some(i));
                }
            }
            let sizes = vec![Size::new(px(0.), px(FILE_ROW_H)); items.len()];
            self.lang_parser.files_scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
            self.lang_parser.files_cache_key = fkey;
            self.lang_parser.cached_files = Rc::new(items);
            self.lang_parser.cached_file_sizes = Rc::new(sizes);
        }

        let q = self
            .lang_parser
            .search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let rkey = (self.lang_parser.data_rev, self.lang_parser.selected_file, q);
        if self.lang_parser.rows_cache_key != rkey {
            let mut rows = Vec::new();
            let mut sizes = Vec::new();
            let (_, sel, ref entry_q) = rkey;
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
                    sizes.push(Size::new(px(0.), px(estimate_entry_height(&e.key, &e.value))));
                }
            }
            self.lang_parser.rows_scroll.set_offset(gpui_kit::point(px(0.), px(0.)));
            self.lang_parser.rows_cache_key = rkey;
            self.lang_parser.cached_rows = Rc::new(rows);
            self.lang_parser.cached_row_sizes = Rc::new(sizes);
        }
    }

    /// 初始化默认路径与游戏内已安装的语言目录快捷项（不自动触发全量解析）。
    pub(crate) fn ensure_lang_parser_defaults(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.lang_parser.defaults_applied {
            return;
        }
        let Some(game_dir) = self.configured_game_dir() else {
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

        self.lang_parser.available_langs = langs;
        self.lang_parser.defaults_applied = true;
    }

    pub(crate) fn page_lang_parser(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let busy = self.lang_parser.busy;
        let path_input = self.lang_parser.path_input.clone();

        let source_card = card(&p)
            .w_full()
            .flex_none()
            .p(px(14.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&path_input)))
                    .child(self.pick_folder_btn(
                        &p,
                        "lp-open-dir",
                        busy,
                        path_input.clone(),
                        cx,
                    ))
                    .child(self.pick_file_btn(
                        &p,
                        "lp-open-file",
                        busy,
                        path_input.clone(),
                        "BinFab",
                        "*.binfab",
                        cx,
                    ))
                    .child(
                        widgets::button("lp-load-btn")
                            .label(i18n::t(if busy {
                                "langparser.loading"
                            } else {
                                "langparser.load"
                            }))
                            .icon("refresh")
                            .kind(BtnKind::Primary)
                            .busy(busy)
                            .disabled(busy)
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_lang_parser_load(cx))),
                    )
                    .child(
                        widgets::button("lp-export-json")
                            .label(i18n::t("langparser.exportJson"))
                            .icon("download")
                            .small()
                            .disabled(busy || self.lang_parser.loaded.is_none())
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
                    ),
            )
            .when(!self.lang_parser.available_langs.is_empty(), |el| {
                let current = self
                    .lang_parser
                    .loaded_path
                    .as_deref()
                    .unwrap_or("");
                el.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.))
                        .children(self.lang_parser.available_langs.iter().enumerate().map(
                            |(idx, (name, dir))| {
                                let dir_str = dir.to_string_lossy().to_string();
                                let active = current.eq_ignore_ascii_case(&dir_str);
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

        let content = self.lang_parser_body(&p, cx);

        v_flex()
            .w_full()
            .h_full()
            .px(px(28.))
            .pt(px(20.))
            .pb(px(20.))
            .gap(px(14.))
            .child(stagger(
                "langparser",
                0,
                page_header(
                    &p,
                    i18n::t("langparser.title"),
                    i18n::t("langparser.subtitle"),
                    "tools",
                ),
            ))
            .child(stagger("langparser", 1, source_card))
            .child(div().flex_1().min_h_0().w_full().child(content))
    }

    fn lang_parser_body(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let Some(loaded) = &self.lang_parser.loaded else {
            return card(p)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(widgets::icon("infoCircle", !p.is_prism(), 24.).text_color(p.ink3))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.ink3)
                        .child(i18n::t("langparser.empty")),
                );
        };

        let files_rc = self.lang_parser.cached_files.clone();
        let file_sizes_rc = self.lang_parser.cached_file_sizes.clone();
        let rows_rc = self.lang_parser.cached_rows.clone();
        let row_sizes_rc = self.lang_parser.cached_row_sizes.clone();
        let total_matched = rows_rc.len();
        let p_file = p.clone();

        let left_pane = card(p)
            .w(px(240.))
            .h_full()
            .flex_none()
            .p(px(10.))
            .gap(px(8.))
            .child(Input::new(&self.lang_parser.file_filter))
            .child(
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
                                    "lp-files-virtual",
                                    file_sizes_rc,
                                    move |this, visible_range, _window, cx| {
                                        let Some(loaded) = &this.lang_parser.loaded else {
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
                                                let active = this.lang_parser.selected_file == target;
                                                let fg = if active { p_file.ink } else { p_file.ink2 };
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
                                                        .when(!active, |el| el.hover(|s| s.bg(p_file.hover)))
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
                                                                .text_color(p_file.ink3)
                                                                .child(count.to_string()),
                                                        )
                                                        .on_click(cx.listener(move |this, _, _, cx| {
                                                            this.lang_parser.selected_file = target;
                                                            cx.notify();
                                                        })),
                                                )
                                            })
                                            .collect::<Vec<_>>()
                                    },
                                )
                                .track_scroll(&self.lang_parser.files_scroll),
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
                                gpui_kit::base::Scrollbar::new(&self.lang_parser.files_scroll)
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

        let stats_text = format!(
            "{} · {}",
            loaded.source_kind.to_uppercase(),
            i18n::tf(
                "langparser.stats",
                &[loaded.files.len().to_string(), total_matched.to_string()],
            )
        );
        let p_row = p.clone();
        let right_pane = card(p)
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.lang_parser.search_input)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(p.ink3)
                            .child(stats_text),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(p.radius_sm())
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.line)
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(260.))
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
                                            let Some(loaded) = &this.lang_parser.loaded else {
                                                return Vec::new();
                                            };
                                            visible_range
                                                .filter_map(|ix| {
                                                    let &(fi, ei) = rows_rc.get(ix)?;
                                                    let entry = loaded.files.get(fi)?.entries.get(ei)?;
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
                                                            .items_start()
                                                            .gap(px(12.))
                                                            .px(px(10.))
                                                            .py(px(6.))
                                                            .rounded(p_row.radius_sm())
                                                            .border_1()
                                                            .border_color(gpui_kit::transparent_black())
                                                            .hover(|s| {
                                                                s.bg(p_row.hover).border_color(p_row.line)
                                                            })
                                                            .child(
                                                                div()
                                                                    .id(gpui_kit::ElementId::NamedInteger(
                                                                        "lp-k".into(),
                                                                        ix as u64,
                                                                    ))
                                                                    .w(px(260.))
                                                                    .flex_none()
                                                                    .overflow_hidden()
                                                                    .cursor_pointer()
                                                                    .text_size(px(12.))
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
                                                                                    &[k_copy.clone()],
                                                                                ),
                                                                                Tone::Info,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    )),
                                                            )
                                                            .child(
                                                                div()
                                                                    .id(gpui_kit::ElementId::NamedInteger(
                                                                        "lp-v".into(),
                                                                        ix as u64,
                                                                    ))
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .cursor_pointer()
                                                                    .text_size(px(12.5))
                                                                    .text_color(p_row.ink)
                                                                    .child(val)
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.write_to_clipboard(
                                                                                ClipboardItem::new_string(
                                                                                    v_copy.clone(),
                                                                                ),
                                                                            );
                                                                            let preview: String = v_copy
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
                                    .track_scroll(&self.lang_parser.rows_scroll),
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
                                    gpui_kit::base::Scrollbar::new(&self.lang_parser.rows_scroll)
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

        h_flex()
            .w_full()
            .h_full()
            .gap(px(14.))
            .child(left_pane)
            .child(right_pane)
    }

    fn run_lang_parser_load(&mut self, cx: &mut Context<Self>) {
        if self.lang_parser.busy {
            return;
        }
        let path_str = self
            .lang_parser
            .path_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        if path_str.is_empty() {
            self.push_toast(i18n::t("langparser.empty"), Tone::Warn, cx);
            return;
        }
        self.lang_parser.busy = true;
        cx.notify();

        let loaded_key = path_str.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { game_binfab::load_language_source(&PathBuf::from(path_str)) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.lang_parser.busy = false;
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
                        this.lang_parser.selected_file = if loaded.files.len() == 1 {
                            Some(0)
                        } else {
                            None
                        };
                        this.lang_parser.loaded = Some(loaded);
                        this.lang_parser.loaded_path = Some(loaded_key);
                        this.lang_parser.data_rev += 1;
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
        if self.lang_parser.busy {
            return;
        }
        let Some(loaded) = self.lang_parser.loaded.clone() else {
            self.push_toast(i18n::t("langparser.needLoad"), Tone::Warn, cx);
            return;
        };
        let sel = self.lang_parser.selected_file;
        let out_name = match sel.and_then(|i| loaded.files.get(i)) {
            Some(f) => format!("{}.json", f.name.trim_end_matches(".binfab")),
            None => {
                let stem = self
                    .lang_parser
                    .loaded_path
                    .as_deref()
                    .and_then(|p| PathBuf::from(p).file_stem().map(|s| s.to_string_lossy().to_string()))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "export".to_string());
                format!("{stem}.json")
            }
        };
        let owner = trovepal_core::tray::main_window_handle();
        let title = i18n::t("langparser.exportJson");
        self.lang_parser.busy = true;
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
                    let out_dir = PathBuf::from(dir);
                    std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
                    let out_file = out_dir.join(out_name);
                    let json = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
                    std::fs::write(&out_file, json).map_err(|e| e.to_string())?;
                    Ok(Some((files.len(), total_entries, out_file.to_string_lossy().to_string())))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.lang_parser.busy = false;
                match res {
                    Ok(Some((fc, ec, path))) => {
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
        if self.lang_parser.busy {
            return;
        }
        let owner = trovepal_core::tray::main_window_handle();
        let file_title = i18n::t("langparser.packJson");
        let dir_title = i18n::t("tools.outputDir");
        self.lang_parser.busy = true;
        cx.notify();

        let task = cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let Some(json_path) = dialog::open_file(&file_title, &[("JSON", "*.json")])? else {
                        return Ok::<_, String>(None);
                    };
                    let Some(out_dir) = dialog::pick_folder(&dir_title, owner)? else {
                        return Ok::<_, String>(None);
                    };
                    let sum = game_binfab::pack_json_to_binfab(
                        &PathBuf::from(json_path),
                        &PathBuf::from(out_dir),
                    )?;
                    Ok(Some(sum))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.lang_parser.busy = false;
                match res {
                    Ok(Some(sum)) => {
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
