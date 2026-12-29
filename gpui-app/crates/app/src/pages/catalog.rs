//! 模组下载页：Trovesaurus 目录（热门 / 全部）+ 搜索 + 下载并导入当前目标。
//!
//! 数据分两次请求：`mods-all` 是完整目录，`mods-hot` 只有引用，联表后才拿到
//! 名称/作者/描述。列表用固定行高的 `v_virtual_list`，缩略图按可见范围在后台加载。

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::gpui::{Pixels, RenderImage, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Div, Entity, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, ScrollStrategy, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, px,
};
use trovepal_core::i18n;
use trovepal_core::modcatalog::{self, CatalogFile, CatalogMod};
use trovepal_core::modimport::TmodImportResult;

use crate::overlay::Tone;
use crate::pages::t_or;
use crate::shell::{AppShell, Page, PreviewImage};
use crate::theme::Palette;
use crate::widgets;

/// 行高固定，供虚拟列表换算滚动位置；与模组管理页保持统一紧凑双行密度。
const CATALOG_ROW_H: f32 = 58.;
const SCROLL_STRIP_W: f32 = 14.;

/// 后台刷新结果：完整目录整体替换，或只更新热门引用。
enum CatalogRefresh {
    Full(PreparedCatalog),
    Hot(Vec<modcatalog::HotRef>),
}

struct PreparedCatalog {
    data: modcatalog::CatalogData,
    sort_keys: Vec<CatalogSortKey>,
    search_blobs: Vec<String>,
    kinds: Vec<(String, usize)>,
}

impl PreparedCatalog {
    fn new(mut data: modcatalog::CatalogData) -> Self {
        data.merge_hot_into_all();
        let items = &data.all;
        let sort_keys = items
            .iter()
            .map(|m| CatalogSortKey {
                name_lower: m.name.to_lowercase(),
                total_downloads: m.total_downloads(),
                hot_downloads: m.hot_downloads.unwrap_or(0),
                date: m.latest_timestamp(),
            })
            .collect();
        let search_blobs = items
            .iter()
            .map(|m| {
                format!(
                    "{} {} {} {} {}",
                    m.name, m.author_name(), m.kind, m.subtype, m.description
                )
                .to_lowercase()
            })
            .collect();
        let kinds = modcatalog::kind_counts(items);
        Self {
            data,
            sort_keys,
            search_blobs,
            kinds,
        }
    }
}

/// 排序派生键,与 `all` 平行(随 data_rev 重建)。
///
/// 排序比较器过去每次比较都 `to_lowercase()`(5500 条 ≈7 万次 String 分配/次
/// 排序)、`parse_count` 反复解析同一字符串——全部挪到这里一次性算好,
/// 排序期零分配。
#[derive(Clone, Default)]
pub(crate) struct CatalogSortKey {
    pub(crate) name_lower: String,
    pub(crate) total_downloads: u64,
    pub(crate) hot_downloads: u64,
    pub(crate) date: u64,
}

/// 排序方式。热门 = 热门名单按近期下载量在前，其余按总下载量随后。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CatalogSort {
    Hot,
    Downloads,
    Date,
    Name,
}

/// 分类标签显示名:zh 走 `catalog.kind.<kind>` i18n 键(映射见 locales),
/// 查不到(如 NPCs / en 语言)回落原始英文。
pub(crate) fn kind_label(kind: &str) -> String {
    i18n::lookup(&format!("catalog.kind.{kind}")).unwrap_or_else(|| kind.to_string())
}

impl CatalogSort {
    fn id(self) -> &'static str {
        match self {
            CatalogSort::Hot => "hot",
            CatalogSort::Downloads => "downloads",
            CatalogSort::Date => "date",
            CatalogSort::Name => "name",
        }
    }

    fn from_id(id: &str) -> Self {
        match id {
            "downloads" => CatalogSort::Downloads,
            "date" => CatalogSort::Date,
            "name" => CatalogSort::Name,
            _ => CatalogSort::Hot,
        }
    }
}

/// 统一模组下载状态（tmod 自动导入 / zip 暂存数据目录）。
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum DownloadStatus {
    Downloading,
    Importing,
    Imported {
        target: String,
        file_names: Vec<String>,
        auto_disabled: bool,
    },
    SavedZip(PathBuf),
    Failed(String),
}

/// 统一模组下载记录（按游戏目标 `target_id` 分别记录）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct DownloadRecord {
    pub(crate) target_id: String,
    pub(crate) mod_id: String,
    pub(crate) name: String,
    pub(crate) format: String,
    pub(crate) downloaded: u64,
    pub(crate) total: Option<u64>,
    pub(crate) status: DownloadStatus,
    pub(crate) finished_at: Option<i64>,
    pub(crate) web_url: String,
}

fn download_history_path() -> PathBuf {
    modcatalog::zip_downloads_dir().join("history.json")
}

fn load_download_history() -> Vec<DownloadRecord> {
    let path = download_history_path();
    let Ok(bytes) = std::fs::read(&path) else {
        return Vec::new();
    };
    let Ok(mut list) = serde_json::from_slice::<Vec<DownloadRecord>>(&bytes) else {
        return Vec::new();
    };
    list.retain(|r| match &r.status {
        DownloadStatus::Downloading | DownloadStatus::Importing => false,
        DownloadStatus::SavedZip(p) => p.exists(),
        DownloadStatus::Imported { .. } | DownloadStatus::Failed(_) => true,
    });
    list
}

fn save_download_history(records: &[DownloadRecord]) {
    let persisted: Vec<&DownloadRecord> = records
        .iter()
        .filter(|r| {
            !matches!(
                r.status,
                DownloadStatus::Downloading | DownloadStatus::Importing
            )
        })
        .take(200)
        .collect();
    let path = download_history_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec(&persisted) {
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &json).is_ok()
            && std::fs::rename(&tmp, &path).is_err()
        {
            let _ = std::fs::write(&path, &json);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(crate) struct CatalogState {
    /// 排序方式（默认热门优先）
    pub(crate) sort: CatalogSort,
    /// 排序方向(下载量/更新默认降序,名称默认升序;再点同项翻转;热门无方向)
    pub(crate) sort_desc: bool,
    /// 分类筛选（空 = 全部；值为 Trovesaurus 的 `type` 字段）
    pub(crate) filter_type: String,
    /// 作者筛选（空 = 全部；点行内作者名设置,再点作者 chip 清除）
    pub(crate) author_filter: String,
    /// 大图预览缓存:`图片 URL -> (适配 880×500 的图, 宽, 高)`。
    /// None=已尝试但失败(防反复重锤);超过上限只保留最新一份。
    pub(crate) preview_big: HashMap<String, Option<(Arc<RenderImage>, f32, f32)>>,
    /// `mods-all` 完整目录（热门模组带标注；按总下载量降序为基准序）
    pub(crate) all: Option<Vec<CatalogMod>>,
    /// 分类 chips 计数（随 data_rev 缓存;原来每帧全量遍历 5500 条重建）
    pub(crate) kinds: Vec<(String, usize)>,
    /// 排序派生键,与 `all` 平行（见 [`CatalogSortKey`]）
    pub(crate) sort_keys: Vec<CatalogSortKey>,
    /// 每条的小写搜索串(name/author/kind/subtype/description 拼接,
    /// 与 `all` 平行)。过去每敲一键对每条 `format!` 拼 haystack——
    /// 现在每次数据装载算一遍,键击期零分配。
    pub(crate) search_blobs: Vec<String>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) search: Entity<InputState>,
    /// 最近一帧渲染出的顶部可见 mod id：后台数据替换时的滚动锚点。
    /// 比直接读 `scroll.offset()` 可靠——滚动输入与后台刷新同一帧到达时，
    /// 偏移量可能还是上一帧的 0，会让替换后的列表弹回顶部。
    pub(crate) viewport_top_id: Option<String>,
    /// 数据修订号：每次抓取成功 +1，让列表缓存失效
    pub(crate) data_rev: u64,
    /// 完整目录是否来自本地缓存（含过期回退）
    pub(crate) from_cache: bool,
    pub(crate) all_fetched_at: i64,
    /// 已下载并解码的缩略图（按 URL 键；None=已尝试但失败）
    pub(crate) thumbs: HashMap<String, Option<Arc<RenderImage>>>,
    thumbs_pending: HashSet<String>,
    thumb_notify_scheduled: bool,
    /// 筛选 + 排序后的索引
    pub(crate) list: Rc<Vec<usize>>,
    pub(crate) item_sizes: Rc<Vec<Size<Pixels>>>,
    pub(crate) list_sig: u64,
    /// 目录项安装态(mod_id → 已安装/需更新)。None=还没算过;服务端反查失败时
    /// 降级(只认「命中最新文件」)且不落签名,下次进页/刷新会重试。
    pub(crate) installed: Option<HashMap<String, modcatalog::ModInstallState>>,
    /// 安装态签名(当前目标 + data_rev);不符才重算
    install_sig: u64,
    /// 安装态计算在途(防重复)
    install_busy: bool,
    /// 当前选中的目录模组 id（保留备用）
    #[allow(dead_code)]
    pub(crate) selected_id: Option<String>,
    /// 模组下载页视图模式：false=列表，true=网格
    pub(crate) view_grid: bool,
    /// 当前展开详情的模组 id
    pub(crate) expanded_id: Option<String>,
    /// 底部详情带描述区的滚动句柄（配套可见滚动条）
    pub(crate) desc_scroll: gpui_kit::ScrollHandle,
    /// 正在下载的模组 id（防连点；下载完成后移除）
    pub(crate) downloading: HashSet<String>,
    /// 已暂存到数据目录的 `.zip` 模组：`mod_id -> 文件路径`
    pub(crate) saved_zips: HashMap<String, PathBuf>,
    /// 统一模组下载进度与记录（最新在前）
    pub(crate) downloads: Vec<DownloadRecord>,
    /// 是否展开统一下载记录面板
    pub(crate) downloads_open: bool,
    pub(crate) scroll: gpui_kit::base::VirtualListScrollHandle,
}

impl CatalogState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let search = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(i18n::t("catalog.searchPh"));
            if let Ok(q) = std::env::var("TROVEPAL_CATALOG_Q") {
                if !q.is_empty() {
                    state = state.default_value(q);
                }
            }
            state
        });
        let mut state = Self {
            sort: CatalogSort::Hot,
            sort_desc: false,
            filter_type: String::new(),
            author_filter: std::env::var("TROVEPAL_CATALOG_AUTHOR").unwrap_or_default(),
            preview_big: HashMap::new(),
            all: None,
            kinds: Vec::new(),
            sort_keys: Vec::new(),
            search_blobs: Vec::new(),
            loading: false,
            error: None,
            search,
            viewport_top_id: None,
            data_rev: 0,
            from_cache: false,
            all_fetched_at: 0,
            thumbs: HashMap::new(),
            thumbs_pending: HashSet::new(),
            thumb_notify_scheduled: false,
            list: Rc::new(Vec::new()),
            item_sizes: Rc::new(Vec::new()),
            list_sig: u64::MAX,
            installed: None,
            install_sig: 0,
            install_busy: false,
            selected_id: None,
            view_grid: false,
            expanded_id: None,
            desc_scroll: gpui_kit::ScrollHandle::default(),
            downloading: HashSet::new(),
            saved_zips: modcatalog::list_saved_zips(),
            downloads: load_download_history(),
            downloads_open: false,
            scroll: gpui_kit::base::VirtualListScrollHandle::new(),
        };
        // 调试钩子:TROVEPAL_CATALOG_SORT=downloads[-desc]|date[-asc]|name[-desc] 直落排序态
        if let Ok(s) = std::env::var("TROVEPAL_CATALOG_SORT") {
            let s = s.trim();
            let (kind, dir) = match s.split_once('-') {
                Some((k, "desc")) => (k, true),
                Some((k, "asc")) => (k, false),
                _ => (s, true),
            };
            let sort = match kind {
                "hot" => Some(CatalogSort::Hot),
                "downloads" => Some(CatalogSort::Downloads),
                "date" => Some(CatalogSort::Date),
                "name" => Some(CatalogSort::Name),
                _ => None,
            };
            if let Some(sort) = sort {
                state.sort = sort;
                state.sort_desc = sort != CatalogSort::Hot && dir;
            }
        }
        state
    }

    fn items(&self) -> &[CatalogMod] {
        self.all.as_deref().unwrap_or(&[])
    }

    pub(crate) fn trim_idle_caches(&mut self, keep_thumbs: bool, keep_preview_big: bool) {
        if !keep_preview_big {
            self.preview_big = HashMap::new();
        }
        if !keep_thumbs {
            self.thumbs = HashMap::new();
        }
    }

    /// 过滤（搜索词 + 分类）+ 排序缓存。任一输入变化才重算。
    /// 排序/过滤全部基于预计算的 [`CatalogSortKey`] / `search_blobs`,零分配。
    ///
    /// `reset_scroll`:用户改搜索/筛选/排序时回顶（现状语义）；后台数据落地时
    /// 传 false，保留阅读位置（由调用方按 mod id 锚定还原）。
    fn refresh(&mut self, query: &str, reset_scroll: bool) {
        let q = query.trim().to_lowercase();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.sort.hash(&mut hasher);
        self.sort_desc.hash(&mut hasher);
        self.filter_type.hash(&mut hasher);
        self.author_filter.hash(&mut hasher);
        self.data_rev.hash(&mut hasher);
        q.hash(&mut hasher);
        let sig = hasher.finish();
        if sig == self.list_sig {
            return;
        }

        let items = self.items();
        let mut list = Vec::with_capacity(items.len());
        for (ix, m) in items.iter().enumerate() {
            if !self.filter_type.is_empty() && m.kind != self.filter_type {
                continue;
            }
            if !self.author_filter.is_empty() && m.author_name() != self.author_filter {
                continue;
            }
            if !q.is_empty()
                && !self
                    .search_blobs
                    .get(ix)
                    .is_some_and(|blob| blob.contains(&q))
            {
                continue;
            }
            list.push(ix);
        }
        let sort = self.sort;
        let desc = self.sort_desc && sort != CatalogSort::Hot;
        let keys = &self.sort_keys;
        list.sort_by(|&a, &b| {
            let base = match sort {
                CatalogSort::Hot => keys[b]
                    .hot_downloads
                    .cmp(&keys[a].hot_downloads)
                    .then_with(|| keys[b].total_downloads.cmp(&keys[a].total_downloads))
                    .then_with(|| keys[a].name_lower.cmp(&keys[b].name_lower)),
                CatalogSort::Downloads => keys[b]
                    .total_downloads
                    .cmp(&keys[a].total_downloads)
                    .then_with(|| keys[a].name_lower.cmp(&keys[b].name_lower)),
                CatalogSort::Date => keys[b]
                    .date
                    .cmp(&keys[a].date)
                    .then_with(|| keys[a].name_lower.cmp(&keys[b].name_lower)),
                CatalogSort::Name => keys[a].name_lower.cmp(&keys[b].name_lower),
            };
            if desc {
                base.reverse()
            } else {
                base
            }
        });
        self.list = Rc::new(list);
        self.item_sizes = Rc::new(
            (0..self.list.len())
                .map(|_| Size {
                    width: px(0.),
                    height: px(CATALOG_ROW_H),
                })
                .collect(),
        );
        self.list_sig = sig;
        if reset_scroll {
            // 用户主动换过滤/排序：列表回顶，同时丢弃旧锚点（否则后台数据
            // 落地会按旧位置把列表拽回去）
            self.viewport_top_id = None;
            self.scroll
                .set_offset(gpui_kit::point(px(0.), px(0.)));
        }
    }
}

impl AppShell {
    pub(crate) fn page_catalog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let header = crate::pages::page_header_with_actions(
            &p,
            i18n::t("nav.catalog"),
            i18n::t("catalog.subtitle"),
            "catalog",
            Some(self.catalog_header_actions(&p, cx)),
        );

        let body = crate::shared_ui::list_page_frame(&p, "catalog-page")
            .relative()
            .child(crate::pages::stagger("catalog", 0, header))
            .child(crate::pages::stagger(
                "catalog",
                1,
                self.catalog_toolbar(&p, window, cx),
            ))
            // 单栏宽屏（100% 宽度，无常驻右栏）：列表模式用虚拟列表 + 底部内联详情带，网格模式展示封面卡片
            .child(if self.catalog.view_grid {
                self.catalog_grid_panel(&p, cx)
            } else {
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .gap(px(10.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .child(self.catalog_list_panel(&p, cx)),
                    )
                    .when(self.catalog.expanded_id.is_some(), |el| {
                        el.child(self.catalog_expanded_strip(&p, cx))
                    })
                    .into_any_element()
            });
        body.when(self.catalog.downloads_open, |el| {
            el.child(
                div()
                    .id("catalog-downloads-backdrop")
                    .absolute()
                    .inset_0()
                    .on_mouse_down(
                        gpui_kit::MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.catalog.downloads_open = false;
                            cx.notify();
                        }),
                    ),
            )
            .child(self.catalog_downloads_panel(&p, cx))
        })
        .into_any_element()
    }

    fn catalog_header_actions(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let cur_target = self.catalog_target_id().unwrap_or_default();
        let active_dl = self
            .catalog
            .downloads
            .iter()
            .filter(|r| {
                r.target_id == cur_target
                    && matches!(
                        r.status,
                        DownloadStatus::Downloading | DownloadStatus::Importing
                    )
            })
            .count();
        let saved_cnt = self.catalog.saved_zips.len();
        let dl_label = if active_dl > 0 {
            format!("{} ({active_dl})", i18n::t("catalog.downloadsTitle"))
        } else if saved_cnt > 0 {
            format!("{} ({saved_cnt})", i18n::t("catalog.downloadsTitle"))
        } else {
            i18n::t("catalog.downloadsTitle")
        };
        let mut dl_btn = widgets::button("catalog-downloads-toggle")
            .icon("download")
            .label(dl_label);
        if active_dl > 0 || self.catalog.downloads_open {
            dl_btn = dl_btn.primary();
        }
        h_flex()
            .gap(px(7.))
            .items_center()
            .child(
                dl_btn
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.downloads_open = !this.catalog.downloads_open;
                        cx.notify();
                    })),
            )
            .child(widgets::segmented(
                p,
                "catalog-view-mode",
                vec![
                    widgets::seg_opt("list", crate::pages::t_or("mods.viewList", "列表")),
                    widgets::seg_opt("grid", crate::pages::t_or("mods.viewGrid", "网格")),
                ],
                if self.catalog.view_grid { "grid" } else { "list" },
                true,
                |this, id, _window, cx| {
                    this.catalog.view_grid = id == "grid";
                    cx.notify();
                },
                cx,
            ))
            .child(
                widgets::button("catalog-refresh")
                    .icon("refresh")
                    .label(i18n::t("catalog.refresh"))
                    .tip(i18n::t("catalog.refreshTip"))
                    .busy(self.catalog.loading)
                    .disabled(self.catalog.loading)
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.spawn_catalog_load(true, cx)
                    })),
            )
            .into_any_element()
    }

    /// 统一下载进度与记录浮层（按当前游戏目标过滤，右上角下拉卡片，不挤压列表空间）。
    fn catalog_downloads_panel(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let cur_target = self.catalog_target_id().unwrap_or_default();
        let cur_target_label = self.catalog_target_label();
        let zip_dir = modcatalog::zip_downloads_dir().to_string_lossy().to_string();
        let has_saved = !self.catalog.saved_zips.is_empty();
        let target_downloads: Vec<(usize, &DownloadRecord)> = self
            .catalog
            .downloads
            .iter()
            .enumerate()
            .filter(|(_, r)| r.target_id == cur_target)
            .collect();
        let has_finished = target_downloads.iter().any(|(_, r)| {
            !matches!(
                r.status,
                DownloadStatus::Downloading | DownloadStatus::Importing
            )
        });
        let total_count = target_downloads.len()
            + self
                .catalog
                .saved_zips
                .keys()
                .filter(|id| !target_downloads.iter().any(|(_, r)| &r.mod_id == *id))
                .count();

        let title_text = match cur_target_label {
            Some(lbl) => format!("{} · {lbl}", i18n::t("catalog.downloadsTitle")),
            None => i18n::t("catalog.downloadsTitle"),
        };
        let header = h_flex()
            .w_full()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(10.))
            .border_b_1()
            .border_color(p.line)
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(widgets::W600)
                    .text_color(p.ink)
                    .child(title_text),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(p.ink3)
                    .child(format!("{total_count}")),
            )
            .child(div().flex_1())
            .when(has_saved, |el| {
                let dir_open = zip_dir.clone();
                el.child(widgets::with_tip(
                    div()
                        .id("cat-dl-open-dir")
                        .size(px(26.))
                        .rounded(p.radius_sm())
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(p.ink2)
                        .hover(move |s| s.bg(p.hover).text_color(p.ink))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let _ = std::fs::create_dir_all(&dir_open);
                            this.open_path(dir_open.clone(), cx);
                        }))
                        .child(widgets::icon("folder", true, 13.).text_color(p.ink2)),
                    i18n::t("catalog.openZipDir"),
                ))
            })
            .when(has_finished, |el| {
                let clear_target = cur_target.clone();
                let clear_label = self
                    .catalog_target_label()
                    .unwrap_or_else(|| i18n::t("catalog.currentTarget"));
                el.child(
                    div()
                        .id("cat-dl-clear")
                        .px(px(7.))
                        .py(px(3.))
                        .rounded(p.radius_sm())
                        .text_size(px(11.5))
                        .text_color(p.ink3)
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hover).text_color(p.ink))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let target = clear_target.clone();
                            this.confirm = Some(crate::prompts::ConfirmAsk {
                                title: i18n::t("catalog.downloadsClearTitle"),
                                text: i18n::tf(
                                    "catalog.downloadsClearConfirm",
                                    std::slice::from_ref(&clear_label),
                                ),
                                ok: i18n::t("catalog.downloadsClearOk"),
                                danger: true,
                                on_ok: Box::new(move |this, cx| {
                                    this.catalog.downloads.retain(|r| {
                                        r.target_id != target
                                            || matches!(
                                                r.status,
                                                DownloadStatus::Downloading
                                                    | DownloadStatus::Importing
                                            )
                                    });
                                    save_download_history(&this.catalog.downloads);
                                    cx.notify();
                                }),
                            });
                            cx.notify();
                        }))
                        .child(i18n::t("catalog.downloadsClear")),
                )
            })
            .child(
                div()
                    .id("cat-dl-close")
                    .size(px(26.))
                    .rounded(p.radius_sm())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(p.ink3)
                    .cursor_pointer()
                    .hover(move |s| s.bg(p.hover).text_color(p.ink))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.catalog.downloads_open = false;
                        cx.notify();
                    }))
                    .child("✕"),
            );

        let mut rows = v_flex()
            .id("catalog-downloads-scroll")
            .w_full()
            .max_h(px(300.))
            .overflow_y_scroll();

        let make_icon_btn = |id: String, icon_name: &'static str, color: gpui_kit::Hsla, hover_color: gpui_kit::Hsla, tip: String| {
            widgets::with_tip(
                div()
                    .id(SharedString::from(id))
                    .size(px(26.))
                    .rounded(p.radius_sm())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(color)
                    .hover(move |s| s.bg(p.hover).text_color(hover_color))
                    .child(widgets::icon(icon_name, true, 13.).text_color(color)),
                tip,
            )
        };

        if total_count == 0 {
            rows = rows.child(
                div()
                    .px(px(14.))
                    .py(px(20.))
                    .text_size(px(12.))
                    .text_color(p.ink3)
                    .child(i18n::t("catalog.downloadsEmpty")),
            );
        } else {
            let mut row_idx = 0usize;
            for (ix, rec) in target_downloads.iter().copied() {
                let (status_txt, status_tone, show_bar, pct) = match &rec.status {
                    DownloadStatus::Downloading => {
                        let txt = match rec.total {
                            Some(t) if t > 0 => {
                                let pcnt = ((rec.downloaded as f64 / t as f64) * 100.0).min(100.0);
                                format!(
                                    "{} · {} / {} ({:.0}%)",
                                    i18n::t("catalog.downloadStatusDownloading"),
                                    format_bytes(rec.downloaded),
                                    format_bytes(t),
                                    pcnt
                                )
                            }
                            _ => format!(
                                "{} · {}",
                                i18n::t("catalog.downloadStatusDownloading"),
                                format_bytes(rec.downloaded)
                            ),
                        };
                        let pct = rec
                            .total
                            .filter(|&t| t > 0)
                            .map(|t| (rec.downloaded as f64 / t as f64 * 100.0).min(100.0))
                            .unwrap_or(0.0);
                        (txt, crate::theme::Tone::Brand, true, pct)
                    }
                    DownloadStatus::Importing => (
                        i18n::t("catalog.downloadStatusImporting"),
                        crate::theme::Tone::Brand,
                        true,
                        100.0,
                    ),
                    DownloadStatus::Imported { auto_disabled, .. } => {
                        if *auto_disabled {
                            (
                                i18n::t("catalog.downloadStatusImportedDisabled"),
                                crate::theme::Tone::Amber,
                                false,
                                100.0,
                            )
                        } else {
                            (
                                i18n::t("catalog.downloadStatusImported"),
                                crate::theme::Tone::Jade,
                                false,
                                100.0,
                            )
                        }
                    }
                    DownloadStatus::SavedZip(_) => (
                        i18n::t("catalog.downloadStatusSavedZip"),
                        crate::theme::Tone::Amber,
                        false,
                        100.0,
                    ),
                    DownloadStatus::Failed(err) => (
                        i18n::tf("catalog.downloadStatusFailed", std::slice::from_ref(err)),
                        crate::theme::Tone::Ruby,
                        false,
                        0.0,
                    ),
                };
                let (fg, _, _) = p.tone_colors(status_tone);
                let web_url = rec.web_url.clone();
                let mut act = h_flex().flex_none().items_center().gap(px(2.));
                match &rec.status {
                    DownloadStatus::SavedZip(path) => {
                        let dir_open = zip_dir.clone();
                        let del_id = rec.mod_id.clone();
                        let del_name = rec.name.clone();
                        let del_path = path.clone();
                        act = act
                            .child(
                                make_icon_btn(
                                    format!("cat-dl-dir-{ix}"),
                                    "folder",
                                    p.ink3,
                                    p.ink,
                                    i18n::t("catalog.openZipDir"),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_path(dir_open.clone(), cx);
                                })),
                            )
                            .child(
                                make_icon_btn(
                                    format!("cat-dl-del-{ix}"),
                                    "trash",
                                    p.ink3,
                                    p.bad_text,
                                    i18n::t("catalog.deleteZip"),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_saved_zip_for_mod(
                                        del_id.clone(),
                                        del_name.clone(),
                                        del_path.clone(),
                                        cx,
                                    );
                                })),
                            );
                    }
                    DownloadStatus::Imported {
                        target,
                        file_names,
                        ..
                    } if !file_names.is_empty() => {
                        let j_target = target.clone();
                        let j_name = file_names[0].clone();
                        let d_target = target.clone();
                        let d_files = file_names.clone();
                        let d_mod_id = rec.mod_id.clone();
                        let d_label = rec.name.clone();
                        act = act
                            .child(
                                make_icon_btn(
                                    format!("cat-dl-jump-{ix}"),
                                    "arrowRight",
                                    p.ink3,
                                    p.accent_text,
                                    i18n::t("catalog.jumpToMod"),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.jump_to_installed_mod(
                                        j_target.clone(),
                                        j_name.clone(),
                                        window,
                                        cx,
                                    );
                                })),
                            )
                            .child(
                                make_icon_btn(
                                    format!("cat-dl-delmod-{ix}"),
                                    "trash",
                                    p.ink3,
                                    p.bad_text,
                                    i18n::t("catalog.deleteMod"),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.delete_imported_mod_from_downloads(
                                        d_mod_id.clone(),
                                        d_label.clone(),
                                        d_target.clone(),
                                        d_files.clone(),
                                        cx,
                                    );
                                })),
                            );
                    }
                    _ => {}
                }
                if !web_url.is_empty() {
                    act = act.child(
                        make_icon_btn(
                            format!("cat-dl-web-{ix}"),
                            "external",
                            p.ink3,
                            p.accent_text,
                            i18n::t("catalog.openPage"),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(e) = this.service.open_external(&web_url) {
                                this.push_toast(e, crate::overlay::Tone::Danger, cx);
                            }
                        })),
                    );
                }
                let is_first = row_idx == 0;
                row_idx += 1;
                rows = rows.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(9.))
                        .when(!is_first, |el| el.border_t_1().border_color(p.line))
                        .hover(move |s| s.bg(p.hover.opacity(0.6)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(widgets::W600)
                                                .text_color(p.ink)
                                                .truncate()
                                                .child(rec.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .border_1()
                                                .border_color(p.accent.opacity(0.32))
                                                .bg(p.accent_soft)
                                                .text_size(px(10.))
                                                .font_family(widgets::MONO_FONT)
                                                .text_color(p.accent_text)
                                                .child(rec.format.to_ascii_uppercase()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(fg)
                                        .truncate()
                                        .child(status_txt),
                                )
                                .when(show_bar, |el| {
                                    el.pt(px(2.)).child(widgets::progress(p, pct))
                                }),
                        )
                        .child(act),
                );
            }

            // 显示从磁盘恢复但不在当前目标会话列表里的已暂存 zip
            for (mod_id, path) in &self.catalog.saved_zips {
                if target_downloads.iter().any(|(_, r)| &r.mod_id == mod_id) {
                    continue;
                }
                let display = self
                    .catalog
                    .all
                    .as_ref()
                    .and_then(|all| all.iter().find(|m| &m.id == mod_id))
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| {
                        path.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(mod_id.as_str())
                            .to_string()
                    });
                let dir_open = zip_dir.clone();
                let del_id = mod_id.clone();
                let del_name = display.clone();
                let del_path = path.clone();
                let web_url = format!("https://trovesaurus.com/mod={mod_id}");
                let (fg, _, _) = p.tone_colors(crate::theme::Tone::Amber);
                let is_first = row_idx == 0;
                row_idx += 1;
                rows = rows.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(9.))
                        .when(!is_first, |el| el.border_t_1().border_color(p.line))
                        .hover(move |s| s.bg(p.hover.opacity(0.6)))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .text_size(px(12.5))
                                                .font_weight(widgets::W600)
                                                .text_color(p.ink)
                                                .truncate()
                                                .child(display),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .px(px(5.))
                                                .py(px(1.))
                                                .rounded(px(4.))
                                                .border_1()
                                                .border_color(p.accent.opacity(0.32))
                                                .bg(p.accent_soft)
                                                .text_size(px(10.))
                                                .font_family(widgets::MONO_FONT)
                                                .text_color(p.accent_text)
                                                .child("ZIP"),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(fg)
                                        .child(i18n::t("catalog.downloadStatusSavedZip")),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .items_center()
                                .gap(px(2.))
                                .child(
                                    make_icon_btn(
                                        format!("cat-saved-dir-{mod_id}"),
                                        "folder",
                                        p.ink3,
                                        p.ink,
                                        i18n::t("catalog.openZipDir"),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_path(dir_open.clone(), cx);
                                    })),
                                )
                                .child(
                                    make_icon_btn(
                                        format!("cat-saved-del-{mod_id}"),
                                        "trash",
                                        p.ink3,
                                        p.bad_text,
                                        i18n::t("catalog.deleteZip"),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_saved_zip_for_mod(
                                            del_id.clone(),
                                            del_name.clone(),
                                            del_path.clone(),
                                            cx,
                                        );
                                    })),
                                )
                                .child(
                                    make_icon_btn(
                                        format!("cat-saved-web-{mod_id}"),
                                        "external",
                                        p.ink3,
                                        p.accent_text,
                                        i18n::t("catalog.openPage"),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = this.service.open_external(&web_url) {
                                            this.push_toast(e, crate::overlay::Tone::Danger, cx);
                                        }
                                    })),
                                ),
                        ),
                );
            }
        }

        v_flex()
            .id("catalog-downloads-panel")
            .occlude()
            .absolute()
            .top(px(58.))
            .right(px(22.))
            .w(px(396.))
            .rounded(p.radius())
            .border_1()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow_lg()
            .overflow_hidden()
            .child(header)
            .child(rows)
            .into_any_element()
    }

    fn catalog_toolbar(
        &self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        // 排序：热门（默认,无方向）/ 下载量 / 更新 / 名称(可点同项翻转方向,箭头指示)
        let sort_active = self.catalog.sort;
        let sort_desc = self.catalog.sort_desc;
        let arrow = if sort_desc { "↓" } else { "↑" };
        let with_arrow = |sort: CatalogSort, base: String| -> String {
            if sort == sort_active && sort != CatalogSort::Hot {
                format!("{base} {arrow}")
            } else {
                base
            }
        };
        let sort_opts = vec![
            widgets::seg_opt(CatalogSort::Hot.id(), i18n::t("catalog.sortHot")),
            widgets::seg_opt(
                CatalogSort::Downloads.id(),
                with_arrow(CatalogSort::Downloads, i18n::t("catalog.sortDownloads")),
            ),
            widgets::seg_opt(
                CatalogSort::Date.id(),
                with_arrow(CatalogSort::Date, i18n::t("catalog.sortDate")),
            ),
            widgets::seg_opt(
                CatalogSort::Name.id(),
                with_arrow(CatalogSort::Name, i18n::t("catalog.sortName")),
            ),
        ];
        let sort = widgets::segmented(
            p,
            "catalog-sort",
            sort_opts,
            sort_active.id(),
            true,
            |this, id, _window, cx| {
                let picked = CatalogSort::from_id(id);
                if picked == this.catalog.sort {
                    // 同项再点:翻转方向(热门是运营排序,无方向)
                    if picked != CatalogSort::Hot {
                        this.catalog.sort_desc = !this.catalog.sort_desc;
                    }
                } else {
                    this.catalog.sort = picked;
                    this.catalog.sort_desc =
                        matches!(picked, CatalogSort::Downloads | CatalogSort::Date);
                }
                this.catalog.list_sig = u64::MAX;
                this.refresh_catalog_list(cx);
                cx.notify();
            },
            cx,
        );

        let total = self.catalog.items().len();
        let shown = self.catalog.list.len();
        let count_text = if self.catalog.loading && self.catalog.all.is_none() {
            i18n::t("catalog.loading")
        } else if shown == total {
            i18n::tf("catalog.countAll", &[modcatalog::format_count(total as u64)])
        } else {
            i18n::tf(
                "catalog.showing",
                &[
                    modcatalog::format_count(shown as u64),
                    modcatalog::format_count(total as u64),
                ],
            )
        };

        let target = self.catalog_target_label();
        let target_text = match &target {
            Some(label) => i18n::tf("catalog.target", std::slice::from_ref(label)),
            None => i18n::t("catalog.noTarget"),
        };

        let mut toolbar = v_flex()
            .w_full()
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(9.))
                    .child(sort)
                    .child(
                        div()
                            .w(px(280.))
                            .flex_none()
                            .child(widgets::input_shell(
                                p,
                                widgets::input_focused(self.catalog.search.clone(), cx, window),
                                Input::new(&self.catalog.search)
                                    .cleanable(true)
                                    .focus_bordered(false),
                            )),
                    )
                    .child(div().flex_1().min_w_0())
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(if target.is_some() { p.ink3 } else { p.bad_text })
                            .whitespace_nowrap()
                            .child(target_text),
                    )
                    .child(
                        div()
                            .font_family(widgets::MONO_FONT)
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .whitespace_nowrap()
                            .child(count_text),
                    ),
            );

        // 分类筛选 chips：数据就绪后出现，「全部」在最前，其余按数量降序。
        // 计数随 data_rev 缓存(装载时算一次),渲染期只读现成列表。
        // 作者筛选激活时,chip 行最前面插一个可关闭的作者片。
        if self.catalog.all.is_some() {
            let mut chips = h_flex().w_full().flex_wrap().gap(px(5.));
            if !self.catalog.author_filter.is_empty() {
                let author = self.catalog.author_filter.clone();
                chips = chips.child(self.mods_chip(
                    p,
                    "catalog-author-filter",
                    author,
                    true,
                    true,
                    |this, cx| {
                        this.catalog.author_filter.clear();
                        this.catalog.list_sig = u64::MAX;
                        this.refresh_catalog_list(cx);
                        cx.notify();
                    },
                    cx,
                ));
            }
            chips = chips.child(self.mods_chip(
                p,
                "catalog-type-all",
                i18n::t("catalog.all"),
                self.catalog.filter_type.is_empty(),
                false,
                |this, cx| {
                    if !this.catalog.filter_type.is_empty() {
                        this.catalog.filter_type.clear();
                        this.catalog.list_sig = u64::MAX;
                        this.refresh_catalog_list(cx);
                        cx.notify();
                    }
                },
                cx,
            ));
            for (kind, count) in &self.catalog.kinds {
                chips = chips.child(self.catalog_kind_chip(p, kind, *count, cx));
            }
            toolbar = toolbar.child(chips);
        }
        toolbar
    }

    fn catalog_list_panel(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let mut panel = crate::shared_ui::list_panel_frame(p, "catalog-list-panel");

        let total = self.catalog.items().len();
        let shown = self.catalog.list.len();
        let active_filter = !self
            .catalog
            .search
            .read(cx)
            .value()
            .trim()
            .is_empty()
            || !self.catalog.filter_type.is_empty()
            || !self.catalog.author_filter.is_empty();
        let header_text = if self.catalog.loading && self.catalog.all.is_none() {
            i18n::t("catalog.loading")
        } else if active_filter {
            i18n::tf(
                "catalog.showing",
                &[
                    modcatalog::format_count(shown as u64),
                    modcatalog::format_count(total as u64),
                ],
            )
        } else {
            i18n::tf("catalog.countAll", &[modcatalog::format_count(total as u64)])
        };
        panel = panel.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .min_h(px(28.))
                .py(px(4.))
                .px(px(14.))
                .border_b_1()
                .border_color(p.line)
                .bg(p.panel2)
                .text_size(px(12.))
                .text_color(p.ink3)
                .child(header_text)
                .child(div().flex_1())
                .when(active_filter, |el| {
                    el.child(
                        widgets::link(
                            p,
                            "catalog-clear",
                            i18n::t("catalog.clearFilters"),
                            false,
                            |this, window, cx| this.clear_catalog_filters(window, cx),
                            cx,
                        ),
                    )
                })
                .child(if self.catalog.from_cache {
                    i18n::tf(
                        "catalog.sourceNoteCached",
                        &[modcatalog::epoch_label(self.catalog.all_fetched_at)],
                    )
                } else {
                    i18n::t("catalog.sourceNote")
                }),
        );

        if self.catalog.loading && self.catalog.all.is_none() {
            panel = panel.child(self.catalog_skeleton(p));
        } else if self.catalog.all.is_none() {
            let err = self
                .catalog
                .error
                .clone()
                .unwrap_or_else(|| i18n::t("catalog.loading"));
            panel = panel.child(widgets::empty_state(
                p,
                "globe",
                i18n::t("catalog.loadFailed"),
                i18n::tf("catalog.error", &[err]),
                Some(
                    widgets::button("catalog-retry")
                        .icon("refresh")
                        .label(i18n::t("catalog.retry"))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.spawn_catalog_load(true, cx)
                        }))
                        .into_any_element(),
                ),
            ));
        } else if shown == 0 {
            panel = panel.child(widgets::empty_state(
                p,
                "search",
                i18n::t("catalog.empty"),
                i18n::t("catalog.emptyHint"),
                Some(
                    widgets::button("catalog-clear-2")
                        .icon("close")
                        .label(i18n::t("catalog.clearFilters"))
                        .render(p)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_catalog_filters(window, cx)
                        }))
                        .into_any_element(),
                ),
            ));
        } else {
            let list_ixs = self.catalog.list.clone();
            let item_sizes = self.catalog.item_sizes.clone();
            let p_ref = *p;
            panel = panel.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .size_full()
                            // 给滚动条让出右侧专用条
                            .pr(px(SCROLL_STRIP_W))
                            .child(
                                gpui_kit::base::v_virtual_list(
                                    cx.entity(),
                                    "catalog-rows",
                                    item_sizes,
                                    move |this, visible_range, _window, cx| {
                                        // 记录当前顶部可见项：后台数据替换时用它
                                        // 还原滚动（scroll.offset() 在输入同帧时可能滞后）
                                        if let Some(ix) = visible_range.clone().next() {
                                            let top_id = list_ixs
                                                .get(ix)
                                                .and_then(|&li| this.catalog.items().get(li))
                                                .map(|m| m.id.clone());
                                            if let Some(id) = top_id {
                                                if this.catalog.viewport_top_id.as_deref()
                                                    != Some(id.as_str())
                                                {
                                                    this.catalog.viewport_top_id = Some(id);
                                                }
                                            }
                                        }
                                        visible_range
                                            .filter_map(|ix| {
                                                let list_ix = *list_ixs.get(ix)?;
                                                let item = this.catalog.items().get(list_ix)?;
                                                Some(this.catalog_row(item, &p_ref, cx))
                                            })
                                            .collect::<Vec<_>>()
                                    },
                                )
                                .track_scroll(&self.catalog.scroll),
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
                                gpui_kit::base::Scrollbar::new(&self.catalog.scroll)
                                    .id("catalog-rows-sb")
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
        }
        panel
    }

    fn catalog_row(
        &self,
        m: &CatalogMod,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let prism = p.is_prism();
        let busy = self.catalog.downloading.contains(&m.id);
        // file 走 Arc:点击闭包要 'static 拥有数据,过去整个 CatalogMod(含
        // 描述/downloads)每帧每可见行克隆一次,现在只捕 id/名字 + Arc 计数
        let file = m.selected_file().map(|f| Arc::new(f.clone()));
        let is_zip = file
            .as_ref()
            .map(|f| f.format.eq_ignore_ascii_case("zip"))
            .unwrap_or(false);
        let zip_saved = is_zip && self.catalog.saved_zips.contains_key(&m.id);
        let unsupported = file
            .as_ref()
            .map(|f| !matches!(f.format.as_str(), "zip" | "tmod"))
            .unwrap_or(true);
        let target_ready = self.catalog_target_label().is_some();
        let can_download = (is_zip || target_ready) && file.is_some() && !unsupported && !busy;
        // 安装态:已装且最新=无按钮(徽章表达);需更新=「更新」按钮(替换旧副本);
        // 未安装=「下载」
        let install_state = self.catalog.installed.as_ref().and_then(|s| s.get(&m.id));
        let needs_update = install_state.map(|s| s.needs_update).unwrap_or(false);
        let installed_current = install_state.map(|s| s.installed && !s.needs_update).unwrap_or(false);
        let replace_stem = if needs_update {
            install_state.and_then(|s| s.local_stem.clone())
        } else {
            None
        };

        let thumb: AnyElement = match m
            .image_url()
            .and_then(|url| self.catalog.thumbs.get(url))
        {
            Some(Some(img)) => gpui_kit::img(img.clone())
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            _ => catalog_thumb_placeholder(m, p),
        };
        // 缩略图（复用 shared_ui::mod_thumb 与模组管理页统一 52×38 圆角框）
        let thumb_click = m.image_url().map(|u| (u.to_string(), m.name.clone()));
        let mut thumb_box = crate::shared_ui::mod_thumb(
            p,
            SharedString::from(format!("catalog-thumb-{}", m.id)).into(),
        );
        if let Some((url, name)) = thumb_click {
            thumb_box = thumb_box
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent.opacity(0.6)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (u, n) = (url.clone(), name.clone());
                    this.open_catalog_preview(u, n, cx);
                }));
            thumb_box = widgets::with_tip(thumb_box, t_or("catalog.viewImage", "点击查看大图"));
        }
        let thumb_box = thumb_box.child(thumb);

        // 名称行:名称 + 分类标签 + 热门/过时徽章（全部左对齐紧贴名称，与模组管理页一致）
        let name_row = h_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(14.))
                    .font_weight(widgets::W600)
                    .text_color(p.ink)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(m.name.clone()),
            )
            .when(!m.kind.is_empty(), |el| {
                let kind_sel = self.catalog.filter_type == m.kind;
                let kind_raw = m.kind.clone();
                el.child(
                    crate::shared_ui::mod_tag_pill(
                        p,
                        SharedString::from(format!("catalog-kind-{}", m.id)),
                        kind_label(&m.kind),
                        kind_sel,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        if this.catalog.filter_type == kind_raw {
                            this.catalog.filter_type.clear();
                        } else {
                            this.catalog.filter_type = kind_raw.clone();
                        }
                        this.catalog.list_sig = u64::MAX;
                        this.refresh_catalog_list(cx);
                        cx.notify();
                    })),
                )
            })
            .when(m.is_hot(), |el| {
                el.child(widgets::badge(
                    p,
                    i18n::t("catalog.hot"),
                    p.accent_text,
                    p.accent.opacity(0.38),
                    p.accent_soft,
                    true,
                    true,
                ))
            })
            .when(m.is_obsolete(), |el| {
                el.child(widgets::badge(
                    p,
                    i18n::t("catalog.obsolete"),
                    p.bad_text,
                    p.bad,
                    p.bad.opacity(0.12),
                    true,
                    true,
                ))
            });

        let mut meta_row = h_flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(11.))
            .text_color(p.ink3);
        if !m.author_name().is_empty() {
            // 作者可点击筛选(选中转品牌色;再点作者 chip 清除)
            let author = m.author_name().to_string();
            let selected = self.catalog.author_filter == author;
            let author_stem = author.clone();
            meta_row = meta_row.child(
                div()
                    .id(SharedString::from(format!("catalog-author-{}", m.id)))
                    .cursor_pointer()
                    .text_color(if selected { p.accent_text } else { p.ink3 })
                    .hover(move |s| s.text_color(p.accent_text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.catalog.author_filter = if this.catalog.author_filter == author_stem {
                            String::new()
                        } else {
                            author_stem.clone()
                        };
                        this.catalog.list_sig = u64::MAX;
                        this.refresh_catalog_list(cx);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .child(widgets::icon("user", !prism, 11.).text_color(if selected {
                                p.accent_text
                            } else {
                                p.ink3
                            }))
                            .child(author),
                    ),
            );
        }
        // 下载量:热门模组同时给近期下载与总下载(过去只显近期,总盘子看不到)
        let total_txt = i18n::tf(
            "catalog.totalDownloads",
            &[modcatalog::format_count(m.total_downloads())],
        );
        let dl = match m.hot_downloads {
            Some(n) => format!(
                "{} · {}",
                i18n::tf("catalog.hotDownloads", &[modcatalog::format_count(n)]),
                total_txt
            ),
            None => total_txt,
        };
        meta_row = meta_row.child(
            h_flex()
                .items_center()
                .gap(px(4.))
                .child(widgets::icon("download", !prism, 11.).text_color(p.ink3))
                .child(div().font_family(widgets::MONO_FONT).child(dl)),
        );
        if let Some(f) = &file {
            if !f.version.is_empty() {
                let ver = f.version.trim().trim_start_matches(['v', 'V']);
                meta_row = meta_row
                    .child(div().text_color(p.line2).child("·"))
                    .child(i18n::tf("catalog.version", &[ver.to_string()]));
            }
            if !f.format.is_empty() {
                meta_row = meta_row
                    .child(div().text_color(p.line2).child("·"))
                    .child(i18n::tf(
                        "catalog.format",
                        &[f.format.to_ascii_uppercase()],
                    ));
            }
        }
        let body = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(3.))
            .child(name_row)
            .child(meta_row);

        let date = m.date_label();
        let dl_id = m.id.clone();
        let dl_name = m.name.clone();
        let file_for_click = file.clone();
        let web_url = m.web_url();
        // 已装且最新:不出按钮,右侧只挂「已安装」徽章;其余按需出「更新/下载」。
        // 安装态徽章放右侧按钮区与动作配对(和名称行的热门/过时、meta 行的
        // 分类三类各占其位,不再挤在一起)
        let actions = h_flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .when_some(install_state, |actions, st| {
                let tone = if st.needs_update {
                    crate::theme::Tone::Amber
                } else {
                    crate::theme::Tone::Jade
                };
                let key = if st.needs_update {
                    "catalog.needsUpdate"
                } else {
                    "catalog.installed"
                };
                let (fg, border, bg) = p.tone_colors(tone);
                actions.child(widgets::badge(p, i18n::t(key), fg, border, bg, false, true))
            })
            .when(zip_saved, |actions| {
                let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Amber);
                actions.child(widgets::badge(
                    p,
                    i18n::t("catalog.zipSaved"),
                    fg,
                    border,
                    bg,
                    false,
                    true,
                ))
            })
            .when(!installed_current, |actions| {
                let mut download_btn = widgets::button(format!("catalog-dl-{}", m.id))
                    .small()
                    .icon(if needs_update { "refresh" } else { "download" })
                    .label(if busy {
                        i18n::t(if needs_update {
                            "catalog.updating"
                        } else {
                            "catalog.downloading"
                        })
                    } else if is_zip {
                        i18n::t(if zip_saved {
                            "catalog.zipRedownload"
                        } else {
                            "catalog.zipDownload"
                        })
                    } else {
                        i18n::t(if needs_update {
                            "catalog.updateBtn"
                        } else {
                            "catalog.download"
                        })
                    })
                    .busy(busy)
                    .disabled(!can_download);
                if !is_zip && !target_ready {
                    download_btn = download_btn.tip(i18n::t("catalog.noTarget"));
                } else if file.is_none() {
                    download_btn = download_btn.tip(i18n::t("catalog.noFile"));
                } else if unsupported {
                    download_btn = download_btn.tip(i18n::t("catalog.formatUnsupported"));
                } else if needs_update {
                    download_btn = download_btn.tip(i18n::t("catalog.updateTip"));
                }
                let replace_for_click = replace_stem.clone();
                actions.child(
                    download_btn
                        .render(p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !can_download {
                                return;
                            }
                            if let Some(file) = file_for_click.clone() {
                                this.start_catalog_download(
                                    dl_id.clone(),
                                    dl_name.clone(),
                                    file,
                                    replace_for_click.clone(),
                                    cx,
                                );
                            }
                        })),
                )
            })
            // 外链按钮(任何状态都在):跳 Trovesaurus 模组页
            .child(widgets::icon_button(
                p,
                SharedString::from(format!("catalog-web-{}", m.id)),
                "external",
                i18n::t("catalog.openPageTip"),
                false,
                move |this, _w, cx| {
                    if let Err(e) = this.service.open_external(&web_url) {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                },
                cx,
            ))
            .child(
                div()
                    .font_family(widgets::MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(p.ink3)
                    .child(date),
            );

        let row_hash = {
            let mut h: u64 = 0xcbf29ce484222325;
            for b in m.id.bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x100000001b3);
            }
            h as usize
        };
        let expanded = self.catalog.expanded_id.as_deref() == Some(m.id.as_str());
        let sel_id = m.id.clone();
        h_flex()
            .id(("catalog-row", row_hash))
            .w_full()
            .h(px(CATALOG_ROW_H))
            .flex_none()
            .overflow_hidden()
            .items_center()
            .gap(px(12.))
            .pl(px(14.))
            .pr(px(16.))
            .py(px(8.))
            .border_b_1()
            .border_color(p.line)
            .cursor_pointer()
            .when(expanded, |el| el.bg(p.accent_soft))
            .when(!expanded, |el| el.hover(move |s| s.bg(p.hover)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.catalog.expanded_id.as_deref() == Some(sel_id.as_str()) {
                    this.catalog.expanded_id = None;
                } else {
                    this.catalog.expanded_id = Some(sel_id.clone());
                }
                cx.notify();
            }))
            .child(thumb_box)
            .child(body)
            .child(actions)
            .into_any_element()
    }

    /// 单栏内联展开详情带（点击行显示，无遮罩、不挤占左侧列表宽度）。
    fn catalog_expanded_strip(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(id) = self.catalog.expanded_id.as_deref() else {
            return div().into_any_element();
        };
        let Some(all) = self.catalog.all.as_ref() else {
            return div().into_any_element();
        };
        let Some(m) = all.iter().find(|x| x.id == id) else {
            return div().into_any_element();
        };
        let file = m.selected_file().map(|f| Arc::new(f.clone()));
        let is_zip = file
            .as_ref()
            .map(|f| f.format.eq_ignore_ascii_case("zip"))
            .unwrap_or(false);
        let saved_zip_path = is_zip
            .then(|| self.catalog.saved_zips.get(&m.id).cloned())
            .flatten();
        let unsupported = file
            .as_ref()
            .map(|f| !matches!(f.format.as_str(), "zip" | "tmod"))
            .unwrap_or(true);
        let busy = self.catalog.downloading.contains(&m.id);
        let target_label = self.catalog_target_label();
        let can_download = (is_zip || target_label.is_some()) && file.is_some() && !unsupported && !busy;
        let install_state = self.catalog.installed.as_ref().and_then(|s| s.get(&m.id));
        let needs_update = install_state.map(|s| s.needs_update).unwrap_or(false);
        let installed_current = install_state.map(|s| s.installed && !s.needs_update).unwrap_or(false);
        let replace_stem = if needs_update {
            install_state.and_then(|s| s.local_stem.clone())
        } else {
            None
        };
        let web_url = format!("https://trovesaurus.com/mod={}", m.id);
        let thumb_click = m.image_url().map(|u| (u.to_string(), m.name.clone()));

        let mut cover = div()
            .id("catalog-exp-cover")
            .flex_none()
            .w_full()
            .h(px(172.))
            .rounded(p.radius_sm())
            .overflow_hidden()
            .border_1()
            .border_color(p.line)
            .bg(p.bg2)
            .flex()
            .items_center()
            .justify_center();
        if let Some(img) = m.image_url().and_then(|u| self.catalog.thumbs.get(u)).and_then(|o| o.clone()) {
            cover = cover.child(
                gpui_kit::img(img)
                    .size_full()
                    .object_fit(ObjectFit::ScaleDown),
            );
        } else {
            cover = cover.child(catalog_thumb_placeholder(m, p));
        }
        if let Some((url, name)) = thumb_click {
            cover = cover
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_catalog_preview(url.clone(), name.clone(), cx);
                }));
        }

        let dl_id = m.id.clone();
        let dl_name = m.name.clone();
        let dl_file = file.clone();
        let dl_replace = replace_stem.clone();
        let btn_label = if busy {
            i18n::t("catalog.downloading")
        } else if is_zip {
            i18n::t(if saved_zip_path.is_some() {
                "catalog.zipRedownload"
            } else {
                "catalog.zipDownload"
            })
        } else if needs_update {
            i18n::tf(
                "catalog.updateToTarget",
                &[target_label
                    .as_deref()
                    .map(str::to_string)
                    .unwrap_or_else(|| i18n::t("catalog.currentTarget"))],
            )
        } else if installed_current {
            i18n::t("catalog.upToDate")
        } else if unsupported {
            i18n::t("catalog.formatUnsupported")
        } else {
            i18n::tf(
                "catalog.downloadAndImport",
                &[target_label.as_deref().unwrap_or("").to_string()],
            )
        };

        let close_btn = div()
            .id("catalog-exp-close-btn")
            .px(px(6.))
            .py(px(2.))
            .rounded(p.radius_sm())
            .text_size(px(11.5))
            .text_color(p.ink3)
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover).text_color(p.ink))
            .on_click(cx.listener(|this, _, _, cx| {
                this.catalog.expanded_id = None;
                cx.notify();
            }))
            .child(i18n::t("mods.collapse"))
            .into_any_element();

        let desc_el = (!m.description.is_empty()).then(|| {
            crate::shared_ui::scroll_desc_box(
                p,
                "catalog-exp-desc",
                "catalog-exp-desc-sb",
                &self.catalog.desc_scroll,
                76.,
                m.description.clone(),
            )
            .into_any_element()
        });

        let zip_alert = saved_zip_path.as_ref().map(|_| {
            let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Amber);
            div()
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .rounded(p.radius_sm())
                .border_1()
                .border_color(border)
                .bg(bg)
                .text_size(px(12.))
                .text_color(fg)
                .child(i18n::t("catalog.zipManualHint"))
                .into_any_element()
        });

        let mut actions_row = h_flex()
            .flex_wrap()
            .gap(px(8.))
            .pt(px(2.))
            .child(
                widgets::button("cat-exp-dl")
                    .small()
                    .primary()
                    .icon("download")
                    .label(btn_label)
                    .busy(busy)
                    .disabled(!can_download || installed_current)
                    .render(p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = dl_file.clone() {
                            this.start_catalog_download(
                                dl_id.clone(),
                                dl_name.clone(),
                                f,
                                dl_replace.clone(),
                                cx,
                            );
                        }
                    })),
            )
            .child(
                widgets::button("cat-exp-web")
                    .small()
                    .icon("external")
                    .label(i18n::t("catalog.openPage"))
                    .render(p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(e) = this.service.open_external(&web_url) {
                            this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        }
                    })),
            );
        if let Some(zip_path) = saved_zip_path {
            let dir_open = modcatalog::zip_downloads_dir().to_string_lossy().to_string();
            let del_id = m.id.clone();
            let del_name = m.name.clone();
            actions_row = actions_row
                .child(
                    widgets::button("cat-exp-zip-dir")
                        .small()
                        .icon("folder")
                        .label(i18n::t("catalog.openZipDir"))
                        .render(p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_path(dir_open.clone(), cx);
                        })),
                )
                .child(
                    widgets::button("cat-exp-zip-del")
                        .small()
                        .danger()
                        .icon("trash")
                        .label(i18n::t("catalog.deleteZip"))
                        .render(p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.delete_saved_zip_for_mod(
                                del_id.clone(),
                                del_name.clone(),
                                zip_path.clone(),
                                cx,
                            );
                        })),
                );
        }
        let actions = actions_row.into_any_element();

        let meta = format!(
            "{} · {} · {} · {}",
            m.author_name(),
            kind_label(&m.kind),
            i18n::tf(
                "catalog.totalDownloads",
                &[modcatalog::format_count(m.total_downloads())],
            ),
            m.date_label()
        );

        crate::shared_ui::mod_detail_strip(
            p,
            cover.into_any_element(),
            m.name.clone(),
            meta,
            "catalog-exp-close",
            close_btn,
            desc_el,
            zip_alert,
            actions,
        )
        .into_any_element()
    }

    /// 模组下载页单栏网格视图（展示当前筛选前 60 条封面卡片，点击弹出底部详情带）。
    fn catalog_grid_panel(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(all) = self.catalog.all.as_ref() else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(div().text_size(px(12.5)).text_color(p.ink3).child("正在加载模组目录…"))
                .into_any_element();
        };
        let mut grid = h_flex()
            .w_full()
            .flex_wrap()
            .items_start()
            .gap(px(10.))
            .p(px(12.));
        for &idx in self.catalog.list.iter().take(60) {
            let Some(m) = all.get(idx) else { continue };
            let expanded = self.catalog.expanded_id.as_deref() == Some(m.id.as_str());
            let sel_id = m.id.clone();
            let mut cover = div()
                .w_full()
                .h(px(108.))
                .bg(p.bg)
                .border_b_1()
                .border_color(p.line)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center();
            if let Some(img) = m.image_url().and_then(|u| self.catalog.thumbs.get(u)).and_then(|o| o.clone()) {
                cover = cover.child(
                    gpui_kit::img(img)
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                );
            } else {
                cover = cover.child(catalog_thumb_placeholder(m, p));
            }
            let card = v_flex()
                .id(SharedString::from(format!("cat-grid-{}", m.id)))
                .w(px(276.))
                .rounded(p.radius())
                .border_1()
                .border_color(if expanded { p.accent } else { p.line })
                .bg(if expanded { p.accent_soft } else { p.panel })
                .overflow_hidden()
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.catalog.expanded_id.as_deref() == Some(sel_id.as_str()) {
                        this.catalog.expanded_id = None;
                    } else {
                        this.catalog.expanded_id = Some(sel_id.clone());
                    }
                    cx.notify();
                }))
                .child(cover)
                .child(
                    v_flex()
                        .p(px(10.))
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(widgets::W600)
                                .text_color(p.ink)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(m.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(p.ink3)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!("{} · {} 下载", m.author_name(), m.total_downloads())),
                        ),
                );
            grid = grid.child(card);
        }

        h_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .gap(px(10.))
            .child(
                div()
                    .id("cat-grid-scroll")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .rounded(p.radius())
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel)
                    .overflow_y_scroll()
                    .child(grid),
            )
            .when(self.catalog.expanded_id.is_some(), |el| {
                el.child(self.catalog_expanded_strip(p, cx))
            })
            .into_any_element()
    }

    #[allow(dead_code)]
    fn active_catalog_mod(&self) -> Option<&CatalogMod> {
        let all = self.catalog.all.as_ref()?;
        if self.catalog.list.is_empty() {
            return None;
        }
        if let Some(sel) = self.catalog.selected_id.as_deref() {
            if let Some(&idx) = self.catalog.list.iter().find(|&&i| {
                all.get(i).map(|m| m.id == sel).unwrap_or(false)
            }) {
                return all.get(idx);
            }
        }
        self.catalog.list.first().and_then(|&i| all.get(i))
    }

    /// 模组下载页右侧详情检查器（已停用，保留备用）。
    #[allow(dead_code)]
    fn catalog_inspector(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let panel = v_flex()
            .w(px(300.))
            .flex_none()
            .h_full()
            .min_h_0()
            .rounded(p.radius())
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .overflow_hidden();

        let Some(m) = self.active_catalog_mod() else {
            return panel
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    v_flex()
                        .items_center()
                        .gap(px(6.))
                        .child(widgets::icon("download", true, 24.).text_color(p.ink3))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.ink3)
                                .child("选择左侧模组查看详情"),
                        ),
                )
                .into_any_element();
        };

        let file = m.selected_file().map(|f| Arc::new(f.clone()));
        let is_zip = file
            .as_ref()
            .map(|f| f.format.eq_ignore_ascii_case("zip"))
            .unwrap_or(false);
        let saved_zip_path = is_zip
            .then(|| self.catalog.saved_zips.get(&m.id).cloned())
            .flatten();
        let unsupported = file
            .as_ref()
            .map(|f| !matches!(f.format.as_str(), "zip" | "tmod"))
            .unwrap_or(true);
        let busy = self.catalog.downloading.contains(&m.id);
        let target_label = self.catalog_target_label();
        let can_download = (is_zip || target_label.is_some()) && file.is_some() && !unsupported && !busy;
        let install_state = self.catalog.installed.as_ref().and_then(|s| s.get(&m.id));
        let needs_update = install_state.map(|s| s.needs_update).unwrap_or(false);
        let installed_current = install_state.map(|s| s.installed && !s.needs_update).unwrap_or(false);
        let replace_stem = if needs_update {
            install_state.and_then(|s| s.local_stem.clone())
        } else {
            None
        };
        let web_url = format!("https://trovesaurus.com/mod={}", m.id);
        let thumb_click = m.image_url().map(|u| (u.to_string(), m.name.clone()));

        let mut cover = div()
            .id("catalog-insp-cover")
            .flex_none()
            .w_full()
            .h(px(156.))
            .rounded(p.radius_sm())
            .overflow_hidden()
            .border_1()
            .border_color(p.line)
            .bg(p.bg)
            .flex()
            .items_center()
            .justify_center();
        if let Some(img) = m.image_url().and_then(|u| self.catalog.thumbs.get(u)).and_then(|o| o.clone()) {
            cover = cover.child(
                gpui_kit::img(img)
                    .size_full()
                    .object_fit(ObjectFit::ScaleDown),
            );
        } else {
            cover = cover.child(catalog_thumb_placeholder(m, p));
        }
        if let Some((url, name)) = thumb_click {
            cover = cover
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_catalog_preview(url.clone(), name.clone(), cx);
                }));
        }

        let header = v_flex()
            .flex_none()
            .w_full()
            .gap(px(2.))
            .px(px(14.))
            .py(px(12.))
            .border_b_1()
            .border_color(p.line)
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(widgets::W650)
                    .text_color(p.ink)
                    .whitespace_normal()
                    .child(m.name.clone()),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child(format!(
                        "{} · {} 次下载 · {}",
                        m.author_name(),
                        m.total_downloads(),
                        m.date_label()
                    )),
            );

        let status_row = h_flex()
            .flex_wrap()
            .gap(px(5.))
            .child({
                let (fg, border, bg) = p.tone_colors(crate::theme::Tone::None);
                widgets::badge(p, kind_label(&m.kind), fg, border, bg, false, false)
            })
            .when(installed_current, |el| {
                let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Jade);
                el.child(widgets::badge(p, "已安装最新".to_string(), fg, border, bg, true, false))
            })
            .when(needs_update, |el| {
                let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Brand);
                el.child(widgets::badge(p, "可更新".to_string(), fg, border, bg, true, false))
            });

        let btn_label = if busy {
            i18n::t("catalog.downloading")
        } else if is_zip {
            i18n::t(if saved_zip_path.is_some() {
                "catalog.zipRedownload"
            } else {
                "catalog.zipDownload"
            })
        } else if needs_update {
            i18n::tf(
                "catalog.updateToTarget",
                &[target_label
                    .as_deref()
                    .map(str::to_string)
                    .unwrap_or_else(|| i18n::t("catalog.currentTarget"))],
            )
        } else if installed_current {
            i18n::t("catalog.upToDate")
        } else if unsupported {
            i18n::t("catalog.formatUnsupported")
        } else {
            i18n::tf(
                "catalog.downloadAndImport",
                &[target_label.as_deref().unwrap_or("").to_string()],
            )
        };

        let dl_id = m.id.clone();
        let dl_name = m.name.clone();
        let dl_file = file.clone();
        let dl_replace = replace_stem.clone();
        let actions = v_flex()
            .flex_none()
            .w_full()
            .gap(px(6.))
            .p(px(12.))
            .border_t_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(
                widgets::button("catalog-insp-dl")
                    .primary()
                    .icon("download")
                    .label(btn_label)
                    .busy(busy)
                    .disabled(!can_download || installed_current)
                    .render(p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(f) = dl_file.clone() {
                            this.start_catalog_download(
                                dl_id.clone(),
                                dl_name.clone(),
                                f,
                                dl_replace.clone(),
                                cx,
                            );
                        }
                    })),
            )
            .child(
                widgets::button("catalog-insp-web")
                    .small()
                    .icon("external")
                    .label(i18n::t("catalog.openPage"))
                    .render(p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(e) = this.service.open_external(&web_url) {
                            this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        }
                    })),
            );

        let body = v_flex()
            .id("catalog-insp-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(14.))
            .gap(px(12.))
            .child(cover)
            .child(status_row)
            .when(!m.description.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.ink2)
                        .whitespace_normal()
                        .child(m.description.clone()),
                )
            });

        panel.child(header).child(body).child(actions).into_any_element()
    }

    fn catalog_skeleton(&self, p: &Palette) -> Div {
        v_flex()
            .w_full()
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child(i18n::t("catalog.firstLoadHint")),
            )
            .children((0..4).map(|i| {
                h_flex()
                    .id(("catalog-skel", i as u64))
                    .w_full()
                    .h(px(CATALOG_ROW_H))
                    .flex_none()
                    .items_center()
                    .gap(px(12.))
                    .px(px(14.))
                    .border_b_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .w(px(88.))
                            .h(px(64.))
                            .flex_none()
                            .rounded(px(8.))
                            .bg(p.panel2),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(px(7.))
                            .child(
                                div()
                                    .w(px(180.))
                                    .h(px(14.))
                                    .rounded(px(4.))
                                    .bg(p.panel2),
                            )
                            .child(
                                div()
                                    .w(px(120.))
                                    .h(px(10.))
                                    .rounded(px(4.))
                                    .bg(p.panel2),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(26.))
                                    .rounded(px(4.))
                                    .bg(p.panel2),
                            ),
                    )
                    .child(
                        div()
                            .w(px(88.))
                            .h(px(26.))
                            .rounded(px(5.))
                            .bg(p.panel2),
                    )
            }))
    }

    /// 目录页大图预览:点击缩略图 → 后台拉原图 → 解码适配 880×500 →
    /// 复用 mods 页的 `preview` 浮层(Esc/遮罩点击/关闭钮都是现成的)。
    /// URL 级缓存,失败记 None 防反复重锤;缓存超上限只留最新一份控内存。
    pub(crate) fn open_catalog_preview(
        &mut self,
        url: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if self.preview.as_ref().map(|p| p.name == name).unwrap_or(false) {
            return;
        }
        if let Some(Some((img, w, h))) = self.catalog.preview_big.get(&url) {
            self.preview = Some(PreviewImage {
                name,
                image: Arc::clone(img),
                width: *w,
                height: *h,
            });
            cx.notify();
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let fetch_url = url.clone();
            let img = cx
                .background_executor()
                .spawn(async move {
                    modcatalog::fetch_image_bytes_cached(&fetch_url)
                        .ok()
                        .and_then(|bytes| crate::thumbs::decode_preview(&bytes, 880.0, 500.0))
                })
                .await;
            this.update(cx, |this, cx| {
                match img {
                    Some((img, w, h)) => {
                        if this.catalog.preview_big.len() > 12 {
                            let keep = url.clone();
                            this.catalog.preview_big.retain(|k, _| k == &keep);
                        }
                        this.catalog
                            .preview_big
                            .insert(url.clone(), Some((Arc::clone(&img), w, h)));
                        this.preview =
                            Some(PreviewImage { name, image: img, width: w, height: h });
                    }
                    None => {
                        this.catalog.preview_big.insert(url, None);
                        this.push_toast(
                            t_or("catalog.previewFailed", "预览图加载失败"),
                            Tone::Danger,
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 下载 + 导入当前目标;`replace_stem` 非 None = 更新流(替换旧副本)。
    /// 从下载记录跳转到模组管理页并定位到对应模组。
    pub(crate) fn jump_to_installed_mod(
        &mut self,
        target: String,
        file_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog.downloads_open = false;
        self.mods_view_target = Some(target);
        self.mods_status = 0;
        self.mods_tag.clear();
        self.mods_author.clear();
        self.mods_conflict_only = false;
        self.mods_update_only = false;
        self.mods_expanded = Some(file_name.clone());
        let search = self.search.clone();
        search.update(cx, |s, cx| s.set_value(file_name, window, cx));
        self.switch_page(Page::Mods, cx);
        self.reload_mods(cx);
        cx.notify();
    }

    /// 从下载记录删除已导入的 `.tmod` 模组并同步刷新模组列表与安装态。
    pub(crate) fn delete_imported_mod_from_downloads(
        &mut self,
        mod_id: String,
        display_name: String,
        target: String,
        file_names: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let svc = Arc::clone(&self.service);
        let target_for_del = target.clone();
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut first_err: Option<String> = None;
                    for fname in &file_names {
                        if let Err(e) = svc.delete_mod(&target, fname) {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                    }
                    first_err.map_or(Ok(()), Err)
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.catalog
                            .downloads
                            .retain(|r| !(r.mod_id == mod_id && r.target_id == target_for_del));
                        save_download_history(&this.catalog.downloads);
                        this.push_toast(
                            i18n::tf("catalog.modDeletedFromDownloads", &[display_name]),
                            Tone::Info,
                            cx,
                        );
                        this.reload_mods(cx);
                        this.reload_game_facts(cx);
                        this.refresh_catalog_installed(cx);
                    }
                    Err(e) => {
                        this.push_toast(e, Tone::Danger, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// 删除已暂存的 `.zip` 文件并同步记录与列表徽章。
    pub(crate) fn delete_saved_zip_for_mod(
        &mut self,
        mod_id: String,
        name: String,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        match modcatalog::delete_saved_zip(&path) {
            Ok(()) => {
                self.catalog.saved_zips.remove(&mod_id);
                self.catalog.downloads.retain(|r| {
                    !(r.mod_id == mod_id && matches!(r.status, DownloadStatus::SavedZip(_)))
                });
                save_download_history(&self.catalog.downloads);
                self.push_toast(
                    i18n::tf("catalog.zipDeleted", &[name]),
                    Tone::Info,
                    cx,
                );
            }
            Err(e) => {
                self.push_toast(
                    i18n::tf("catalog.zipDeleteFailed", &[e]),
                    Tone::Danger,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 按钮进入 busy，完成后 toast 并刷新模组计数与安装态。
    pub(crate) fn start_catalog_download(
        &mut self,
        mod_id: String,
        name: String,
        file: Arc<CatalogFile>,
        replace_stem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let is_zip = file.format.eq_ignore_ascii_case("zip");
        let target = if is_zip {
            None
        } else {
            let Some(t) = self.catalog_target_id() else {
                self.push_toast(
                    i18n::t("catalog.noTarget"),
                    Tone::Danger,
                    cx,
                );
                return;
            };
            Some(t)
        };
        let key = mod_id.clone();
        if !self.catalog.downloading.insert(key.clone()) {
            return;
        }
        let rec_target = target.clone().unwrap_or_else(|| self.catalog_target_id().unwrap_or_default());
        let web_url = format!("https://trovesaurus.com/mod={mod_id}");
        self.catalog
            .downloads
            .retain(|r| !(r.mod_id == mod_id && r.target_id == rec_target));
        self.catalog.downloads.insert(
            0,
            DownloadRecord {
                target_id: rec_target.clone(),
                mod_id: mod_id.clone(),
                name: name.clone(),
                format: file.format.to_ascii_lowercase(),
                downloaded: 0,
                total: None,
                status: DownloadStatus::Downloading,
                finished_at: None,
                web_url,
            },
        );
        self.catalog.downloads_open = true;
        cx.notify();

        let dl_bytes = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(0));
        let done_flag = Arc::new(AtomicBool::new(false));
        let dl_poll = Arc::clone(&dl_bytes);
        let total_poll = Arc::clone(&total_bytes);
        let done_poll = Arc::clone(&done_flag);
        let poll_id = mod_id.clone();
        let poll_target = rec_target.clone();
        self.push_task(cx.spawn(async move |this, cx| {
            while !done_poll.load(Ordering::Relaxed) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(120))
                    .await;
                let got = dl_poll.load(Ordering::Relaxed);
                let tot = total_poll.load(Ordering::Relaxed);
                let updated = this.update(cx, |this, cx| {
                    if let Some(rec) = this
                        .catalog
                        .downloads
                        .iter_mut()
                        .find(|r| r.mod_id == poll_id && r.target_id == poll_target)
                    {
                        rec.downloaded = got;
                        rec.total = (tot > 0).then_some(tot);
                        if tot > 0 && got >= tot && matches!(rec.status, DownloadStatus::Downloading)
                        {
                            rec.status = DownloadStatus::Importing;
                        }
                        cx.notify();
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        }));

        let svc = std::sync::Arc::clone(&self.service);
        let cb_dl = Arc::clone(&dl_bytes);
        let cb_total = Arc::clone(&total_bytes);
        let bg_id = mod_id.clone();
        let bg_name = name.clone();
        let task = if is_zip {
            let zip_target = rec_target.clone();
            cx.spawn(async move |this, cx| {
                let res: Result<Option<PathBuf>, String> = cx
                    .background_executor()
                    .spawn(async move {
                        let control = modcatalog::CatalogDownloadControl::new();
                        let progress = move |got: u64, tot: Option<u64>| {
                            cb_dl.store(got, Ordering::Relaxed);
                            if let Some(t) = tot {
                                cb_total.store(t, Ordering::Relaxed);
                            }
                        };
                        svc.download_catalog_zip_with_progress(
                            &bg_id,
                            &bg_name,
                            &file,
                            &control,
                            Some(&progress),
                        )
                    })
                    .await;
                done_flag.store(true, Ordering::Relaxed);
                this.update(cx, |this, cx| {
                    this.catalog.downloading.remove(&key);
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    match res {
                        Ok(Some(path)) => {
                            this.catalog.saved_zips.insert(key.clone(), path.clone());
                            if let Some(rec) = this
                                .catalog
                                .downloads
                                .iter_mut()
                                .find(|r| r.mod_id == key && r.target_id == zip_target)
                            {
                                rec.status = DownloadStatus::SavedZip(path);
                                rec.finished_at = Some(now);
                            }
                            this.catalog.expanded_id = Some(key.clone());
                            this.push_toast(
                                i18n::tf("catalog.zipSavedToast", &[name]),
                                Tone::Info,
                                cx,
                            );
                        }
                        Ok(None) => {
                            this.catalog.downloads.retain(|r| r.mod_id != key);
                        }
                        Err(e) => {
                            if let Some(rec) = this
                                .catalog
                                .downloads
                                .iter_mut()
                                .find(|r| r.mod_id == key)
                            {
                                rec.status = DownloadStatus::Failed(e.clone());
                                rec.finished_at = Some(now);
                            }
                            this.push_toast(
                                i18n::tf("catalog.downloadFailed", &[e]),
                                Tone::Danger,
                                cx,
                            );
                        }
                    }
                    save_download_history(&this.catalog.downloads);
                    cx.notify();
                })
                .ok();
            })
        } else {
            let target = target.unwrap_or_default();
            let target_for_ui = target.clone();
            cx.spawn(async move |this, cx| {
                let res: Result<Option<(TmodImportResult, bool)>, String> = cx
                    .background_executor()
                    .spawn(async move {
                        let control = modcatalog::CatalogDownloadControl::new();
                        let progress = move |got: u64, tot: Option<u64>| {
                            cb_dl.store(got, Ordering::Relaxed);
                            if let Some(t) = tot {
                                cb_total.store(t, Ordering::Relaxed);
                            }
                        };
                        let outcome = svc.download_catalog_mod_with_progress(
                            &target,
                            &bg_id,
                            &file,
                            replace_stem.as_deref(),
                            &control,
                            Some(&progress),
                        )?;
                        let Some(result) = outcome else {
                            return Ok(None);
                        };
                        // 若新导入的模组与已启用模组存在冲突，自动将其设为禁用
                        let mut auto_disabled = false;
                        if !result.imported.is_empty() && !trovepal_core::gamedir::is_game_running() {
                            if let Ok(all_mods) = svc.list_mods(&target) {
                                let known: Vec<trovepal_core::mods::EnabledMeta> = all_mods
                                    .iter()
                                    .filter(|m| m.enabled)
                                    .map(|m| trovepal_core::mods::EnabledMeta {
                                        file_name: m.file_name.clone(),
                                        author: m.author.clone(),
                                        conflicts: m.conflicts.clone(),
                                    })
                                    .collect();
                                for stem in &result.imported {
                                    if let Some(cur) = all_mods.iter().find(|m| &m.file_name == stem) {
                                        let hits_enabled = cur.conflicts.iter().any(|other| {
                                            all_mods.iter().any(|x| x.file_name == *other && x.enabled)
                                        });
                                        if hits_enabled
                                            && cur.enabled
                                            && svc.toggle_mod(&target, stem, false, &known).is_ok()
                                        {
                                            auto_disabled = true;
                                        }
                                    }
                                }
                            }
                        }
                        Ok(Some((result, auto_disabled)))
                    })
                    .await;
                done_flag.store(true, Ordering::Relaxed);
                this.update(cx, |this, cx| {
                    this.catalog.downloading.remove(&key);
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    match res {
                        Ok(Some((result, auto_disabled))) => {
                            let imported_any = !result.imported.is_empty()
                                || !result.cfg_imported.is_empty();
                            match catalog_import_outcome(&result, &name) {
                                Ok(msg) => {
                                    if let Some(rec) = this
                                        .catalog
                                        .downloads
                                        .iter_mut()
                                        .find(|r| r.mod_id == key && r.target_id == target_for_ui)
                                    {
                                        rec.status = DownloadStatus::Imported {
                                            target: target_for_ui.clone(),
                                            file_names: result.imported.clone(),
                                            auto_disabled,
                                        };
                                        rec.finished_at = Some(now);
                                    }
                                    if auto_disabled {
                                        this.push_toast(
                                            i18n::tf("catalog.importedDisabledToast", &[name]),
                                            Tone::Info,
                                            cx,
                                        );
                                    } else {
                                        this.push_toast(msg, Tone::Success, cx);
                                    }
                                }
                                Err(msg) => {
                                    if let Some(rec) = this
                                        .catalog
                                        .downloads
                                        .iter_mut()
                                        .find(|r| r.mod_id == key)
                                    {
                                        rec.status = DownloadStatus::Failed(msg.clone());
                                        rec.finished_at = Some(now);
                                    }
                                    this.push_toast(msg, Tone::Danger, cx);
                                }
                            }
                            if imported_any {
                                this.reload_mods(cx);
                                if this.catalog.downloading.is_empty() {
                                    this.reload_game_facts(cx);
                                }
                                this.refresh_catalog_installed(cx);
                            }
                        }
                        Ok(None) => {
                            this.catalog.downloads.retain(|r| r.mod_id != key);
                        }
                        Err(e) => {
                            if let Some(rec) = this
                                .catalog
                                .downloads
                                .iter_mut()
                                .find(|r| r.mod_id == key)
                            {
                                rec.status = DownloadStatus::Failed(e.clone());
                                rec.finished_at = Some(now);
                            }
                            this.push_toast(
                                i18n::tf("catalog.downloadFailed", &[e]),
                                Tone::Danger,
                                cx,
                            );
                        }
                    }
                    save_download_history(&this.catalog.downloads);
                    cx.notify();
                })
                .ok();
            })
        };
        self.push_task(task);
    }

    pub(crate) fn ensure_catalog_loaded(&mut self, cx: &mut Context<Self>) {
        if self.catalog.all.is_none() && !self.catalog.loading {
            self.spawn_catalog_load(false, cx);
        }
        // 安装态:目录就绪但签名不符(未算过/换目标/上次反查失败)时补算。
        // 签名与在途守卫让重复调用是廉价的空操作。
        if self.catalog.all.is_some() {
            self.refresh_catalog_installed(cx);
        }
    }

    /// 目录页安装态计算(哈希比对,本项目自研落地),**两阶段**:
    /// ①后台扫当前目标的本地 tmod 内容哈希(`mods::content_hash`,头部 MD5,毫秒级);
    /// ②**阶段一(零网络)**:用进程内反查缓存即时重算——删除的模组立刻消失、
    ///   下载的模组若哈希=服务端最新立即标「已安装」,不等网络;
    /// ③**阶段二**:缓存未覆盖的新哈希走 `resolve_hashes` 反查补全,成功才落签名。
    /// 反查失败不落签名,下次触发(进页/刷新/reload_mods)自动重试;
    /// 签名含 `mods_rev`:模组页删除/导入后(reload_mods 必经)目录页再进时
    /// 签名必然不符,安装态随之重算。
    pub(crate) fn refresh_catalog_installed(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.catalog_target_id() else {
            return;
        };
        if self.catalog.install_busy {
            return;
        }
        let cur_sig = install_sig(&target, self.catalog.data_rev, self.mods_rev);
        if self.catalog.install_sig == cur_sig && self.catalog.installed.is_some() {
            return;
        }
        self.catalog.install_busy = true;
        let svc = std::sync::Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let scan_target = target.clone();
            let snapshot = cx
                .background_executor()
                .spawn(async move {
                    let local = svc.mod_content_hashes(&scan_target).ok()?;
                    let hashes: Vec<_> = local.values().cloned().collect();
                    let cached = modcatalog::peek_resolve_hashes(&hashes);
                    Some((local, hashes, cached))
                })
                .await;
            let current = |shell: &Self| {
                shell.catalog_target_id().as_deref() == Some(target.as_str())
                    && install_sig(&target, shell.catalog.data_rev, shell.mods_rev) == cur_sig
            };
            let Some((local, hashes, cached)) = snapshot else {
                this.update(cx, |this, cx| {
                    this.catalog.install_busy = false;
                    if current(this) {
                        this.catalog.installed = Some(Default::default());
                    } else {
                        this.refresh_catalog_installed(cx);
                    }
                    cx.notify();
                })
                .ok();
                return;
            };
            // 已覆盖的集合只计算一次，否则先用本地数据展示，再补查新增哈希。
            let done = this
                .update(cx, |this, cx| {
                    if !current(this) {
                        this.catalog.install_busy = false;
                        this.refresh_catalog_installed(cx);
                        return true;
                    }
                    this.catalog.installed = Some(modcatalog::install_states(
                        this.catalog.items(),
                        &local,
                        cached.as_ref(),
                    ));
                    if cached.is_some() {
                        this.catalog.install_sig = cur_sig;
                        this.catalog.install_busy = false;
                    }
                    cx.notify();
                    cached.is_some()
                })
                .unwrap_or(true);
            if done {
                return;
            }
            let resolved = cx
                .background_executor()
                .spawn(async move { modcatalog::resolve_hashes_cached(&hashes) })
                .await;
            this.update(cx, |this, cx| {
                this.catalog.install_busy = false;
                if !current(this) {
                    this.refresh_catalog_installed(cx);
                } else if let Some(resolved) = resolved {
                    this.catalog.installed = Some(modcatalog::install_states(
                        this.catalog.items(),
                        &local,
                        Some(&resolved),
                    ));
                    this.catalog.install_sig = cur_sig;
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// 目录装载：**缓存先显示，联网刷新放后台**（stale-while-revalidate）。
    ///
    /// ① 内存无数据时先读磁盘缓存（零网络）→ 立刻渲染列表与分类 chips；
    /// ② 后台刷新：缓存未过期（6h）且非手动 → 只拉 KB 级热门引用就地更新；
    ///    过期/手动/首次 → 拉完整目录并整体替换（保持当前阅读位置）；
    /// ③ 失败：已有缓存内容时静默（手动刷新才 toast），无数据才进错误空态。
    ///
    /// `force` = 用户点刷新/重试：强制完整刷新并提示失败；**不跳过缓存首显**，
    /// 否则无内存数据时又会退回“等网络才有内容”。
    pub(crate) fn spawn_catalog_load(&mut self, force: bool, cx: &mut Context<Self>) {
        if self.catalog.loading {
            return;
        }
        self.catalog.loading = true;
        if force {
            self.catalog.error = None;
        }
        cx.notify();

        // 首屏只读缓存（仅当内存还没有数据）；手动刷新保留当前列表
        let show_cache = self.catalog.all.is_none();
        // 离线验收钩子：跳过联网刷新，只验证“纯缓存秒出”
        let offline = std::env::var("TROVEPAL_CATALOG_OFFLINE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);

        let task = cx.spawn(async move |this, cx| {
            // ① 缓存首显：只读盘，永不联网
            if show_cache {
                let cached = cx
                    .background_executor()
                    .spawn(async { modcatalog::load_catalog_cached().map(PreparedCatalog::new) })
                    .await;
                this.update(cx, |this, cx| {
                    if let Some(data) = cached {
                        this.apply_catalog_data(data, false, cx);
                    }
                })
                .ok();
            }

            if offline {
                this.update(cx, |this, cx| {
                    this.catalog.loading = false;
                    if this.catalog.all.is_none() {
                        this.catalog.error =
                            Some(i18n::t("catalog.offlineNoCache"));
                    }
                    cx.notify();
                })
                .ok();
                return;
            }

            // ② 联网刷新：按缓存年龄决定只刷热门还是完整刷新
            let state = this
                .update(cx, |this, _| {
                    (this.catalog.all.is_some(), this.catalog.all_fetched_at)
                })
                .ok()
                .unwrap_or((false, 0));
            let (has_data, fetched_at) = state;
            let hot_only =
                !force && has_data && modcatalog::cache_is_fresh(fetched_at);
            trovepal_core::diag::note(
                "catalog",
                format!(
                    "refresh: force={force} has_data={has_data} age_ok={} hot_only={hot_only}",
                    modcatalog::cache_is_fresh(fetched_at)
                ),
            );

            let res = cx
                .background_executor()
                .spawn(async move {
                    if hot_only {
                        modcatalog::refresh_catalog_hot().map(CatalogRefresh::Hot)
                    } else {
                        modcatalog::refresh_catalog_full()
                            .map(PreparedCatalog::new)
                            .map(CatalogRefresh::Full)
                    }
                })
                .await;

            this.update(cx, |this, cx| {
                this.catalog.loading = false;
                match res {
                    Ok(CatalogRefresh::Full(data)) => {
                        // 已有列表时保留用户阅读位置，首装/无数据则保持回顶
                        let preserve = this.catalog.all.is_some();
                        this.apply_catalog_data(data, preserve, cx);
                    }
                    Ok(CatalogRefresh::Hot(refs)) => {
                        this.apply_catalog_hot(refs, cx);
                    }
                    Err(e) => {
                        trovepal_core::diag::note(
                            "catalog",
                            format!("refresh failed: {e}"),
                        );
                        if this.catalog.all.is_some() {
                            // 自动刷新失败静默（缓存仍可看）；手动刷新才提示
                            if force {
                                this.push_toast(
                                    i18n::tf("catalog.error", &[e]),
                                    Tone::Danger,
                                    cx,
                                );
                            }
                        } else {
                            this.catalog.error = Some(e);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 完整目录（缓存或联网）落地后的统一入口。
    ///
    /// `preserve_scroll` = 后台刷新替换数据（按顶部可见 mod id 还原位置）；
    /// 首屏装载传 false（列表本来在顶部，避免沿用上一份数据的偏移）。
    fn apply_catalog_data(
        &mut self,
        prepared: PreparedCatalog,
        preserve_scroll: bool,
        cx: &mut Context<Self>,
    ) {
        let PreparedCatalog {
            data,
            sort_keys,
            search_blobs,
            kinds,
        } = prepared;
        let anchor = if preserve_scroll && self.page == Page::Catalog {
            self.catalog_top_anchor()
        } else {
            None
        };
        trovepal_core::diag::note(
            "catalog",
            format!(
                "apply: cache={} preserve={preserve_scroll} page={:?} offset={:.0} list={} anchor={anchor:?}",
                data.from_cache,
                self.page,
                self.catalog.scroll.offset().y.as_f32(),
                self.catalog.list.len()
            ),
        );
        self.catalog.from_cache = data.from_cache;
        self.catalog.all_fetched_at = data.all_fetched_at;
        self.catalog.all = Some(data.all);
        self.catalog.error = None;
        self.catalog.data_rev = self.catalog.data_rev.wrapping_add(1);
        self.catalog.sort_keys = sort_keys;
        self.catalog.search_blobs = search_blobs;
        self.catalog.kinds = kinds;
        self.catalog.list_sig = u64::MAX;
        self.refresh_catalog_list_with(cx, !preserve_scroll);
        self.restore_catalog_anchor(anchor);
        // 目录数据变了，安装态重算（本地哈希 + 服务端反查）
        self.refresh_catalog_installed(cx);
    }

    /// 合并热门引用，更新热门排序键并保留阅读位置。
    fn apply_catalog_hot(
        &mut self,
        refs: Vec<modcatalog::HotRef>,
        cx: &mut Context<Self>,
    ) {
        if self.catalog.all.is_none() {
            return;
        }
        let anchor = if self.page == Page::Catalog {
            self.catalog_top_anchor()
        } else {
            None
        };
        if let Some(all) = self.catalog.all.as_mut() {
            modcatalog::apply_hot_refs(all, &refs);
            for (key, item) in self.catalog.sort_keys.iter_mut().zip(all) {
                key.hot_downloads = item.hot_downloads.unwrap_or(0);
            }
        }
        trovepal_core::diag::note(
            "catalog",
            format!(
                "apply_hot: refs={} page={:?} offset={:.0} anchor={anchor:?}",
                refs.len(),
                self.page,
                self.catalog.scroll.offset().y.as_f32()
            ),
        );
        self.catalog.data_rev = self.catalog.data_rev.wrapping_add(1);
        self.catalog.list_sig = u64::MAX;
        self.refresh_catalog_list_with(cx, false);
        self.restore_catalog_anchor(anchor);
        // 热门 fileid 变化会影响 selected_file/安装态
        self.refresh_catalog_installed(cx);
    }

    /// 当前列表顶部可见的 mod id（后台换数据前记录，落地后按它还原滚动）。
    ///
    /// 优先用最近一帧渲染出的顶部项：滚动输入和后台刷新同一帧到达时，
    /// `scroll.offset()` 可能还是旧值（0），据此锚定会把列表弹回顶部。
    fn catalog_top_anchor(&self) -> Option<String> {
        if let Some(id) = &self.catalog.viewport_top_id {
            let exists = self.catalog.list.iter().any(|&ix| {
                self.catalog
                    .items()
                    .get(ix)
                    .is_some_and(|m| &m.id == id)
            });
            if exists {
                return Some(id.clone());
            }
        }
        if self.catalog.list.is_empty() {
            return None;
        }
        let top = (-self.catalog.scroll.offset().y.as_f32()).max(0.);
        let ix = (top / CATALOG_ROW_H).floor() as usize;
        let list_ix = *self.catalog.list.get(ix)?;
        self.catalog.items().get(list_ix).map(|m| m.id.clone())
    }

    /// 在新列表里找同一 mod，把它滚回顶部；找不到（被筛掉/下架）则保留偏移，
    /// 由虚拟列表在布局时自行 clamp。
    fn restore_catalog_anchor(&self, anchor: Option<String>) {
        let Some(id) = anchor else {
            return;
        };
        let Some(pos) = self.catalog.list.iter().position(|&ix| {
            self.catalog
                .items()
                .get(ix)
                .is_some_and(|m| m.id == id)
        }) else {
            trovepal_core::diag::note(
                "catalog",
                format!("restore: anchor={id} not found, list={}", self.catalog.list.len()),
            );
            return;
        };
        trovepal_core::diag::note(
            "catalog",
            format!(
                "restore: anchor={id} pos={pos} offset={:.0}",
                self.catalog.scroll.offset().y.as_f32()
            ),
        );
        self.catalog.scroll.scroll_to_item(pos, ScrollStrategy::Top);
    }

    pub(crate) fn refresh_catalog_list(&mut self, cx: &Context<Self>) {
        self.refresh_catalog_list_with(cx, true);
    }

    /// `reset_scroll=true`：用户改搜索/筛选/排序，列表回顶（现状语义）；
    /// false：后台数据落地，保留阅读位置（调用方随后按锚点还原）。
    fn refresh_catalog_list_with(&mut self, cx: &Context<Self>, reset_scroll: bool) {
        if self.page != crate::shell::Page::Catalog {
            return;
        }
        // SharedString 直接按 &str 传(过去每帧 to_string() 分配一次)
        let query = self.catalog.search.read(cx).value();
        self.catalog.refresh(&query, reset_scroll);
    }

    /// 按虚拟列表可见区预加载缩略图：每 400ms tick 最多取 8 张，
    /// 失败也记 None，避免反复请求同一 URL。
    pub(crate) fn preload_catalog_thumbs(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Catalog || self.catalog.all.is_none() {
            return;
        }
        let viewport = self.catalog.scroll.bounds().size.height.as_f32();
        let scroll_top = (-self.catalog.scroll.offset().y.as_f32()).max(0.);
        let first = ((scroll_top / CATALOG_ROW_H).floor() as usize).saturating_sub(2);
        let last = if viewport > 0. {
            (((scroll_top + viewport) / CATALOG_ROW_H).ceil() as usize + 3)
                .min(self.catalog.list.len())
        } else {
            (first + 16).min(self.catalog.list.len())
        };

        const MAX_IN_FLIGHT: usize = 8;
        if self.catalog.thumbs.len() > 160 {
            let items = self.catalog.items();
            let visible_urls: HashSet<String> = (first..last)
                .filter_map(|ix| {
                    let &list_ix = self.catalog.list.get(ix)?;
                    items.get(list_ix)?.image_url().map(str::to_string)
                })
                .collect();
            self.catalog
                .thumbs
                .retain(|url, _| visible_urls.contains(url.as_str()));
        }
        let available = MAX_IN_FLIGHT.saturating_sub(self.catalog.thumbs_pending.len());
        if available == 0 {
            return;
        }
        let mut wanted: Vec<String> = Vec::new();
        {
            let items = self.catalog.items();
            for ix in first..last {
                let Some(&list_ix) = self.catalog.list.get(ix) else {
                    continue;
                };
                let Some(m) = items.get(list_ix) else {
                    continue;
                };
                let Some(url) = m.image_url() else {
                    continue;
                };
                if self.catalog.thumbs.contains_key(url)
                    || self.catalog.thumbs_pending.contains(url)
                    || wanted.iter().any(|queued| queued == url)
                {
                    continue;
                }
                wanted.push(url.to_string());
                if wanted.len() == available {
                    break;
                }
            }
        }

        for url in wanted {
            self.catalog.thumbs_pending.insert(url.clone());
            let task = cx.spawn(async move |this, cx| {
                let (url, img) = cx
                    .background_executor()
                    .spawn(async move {
                        let img = modcatalog::fetch_image_bytes_cached(&url)
                            .ok()
                            .and_then(|bytes| crate::thumbs::decode_thumb(&bytes));
                        (url, img)
                    })
                    .await;
                let schedule_notify = this
                    .update(cx, |this, _| {
                        this.catalog.thumbs_pending.remove(&url);
                        let visible_change = img.is_some() && this.page == Page::Catalog;
                        this.catalog.thumbs.insert(url, img);
                        if visible_change && !this.catalog.thumb_notify_scheduled {
                            this.catalog.thumb_notify_scheduled = true;
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if schedule_notify {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(24))
                        .await;
                    this.update(cx, |this, cx| {
                        this.catalog.thumb_notify_scheduled = false;
                        if this.page == Page::Catalog {
                            cx.notify();
                        }
                    })
                    .ok();
                }
            });
            self.push_task(task);
        }
    }

    /// 清空搜索词 + 分类筛选（列表头「清除筛选」/ 空态按钮共用）
    pub(crate) fn clear_catalog_filters(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.catalog.search.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        self.catalog.filter_type.clear();
        self.catalog.author_filter.clear();
        self.catalog.list_sig = u64::MAX;
        self.refresh_catalog_list(cx);
        cx.notify();
    }

    /// 分类筛选 chip(比 mods_chip 更醒目):中文标签 + mono 计数,
    /// 点击按分类筛选(与行内分类徽章同语义,选中实心)。
    fn catalog_kind_chip(
        &self,
        p: &Palette,
        kind: &str,
        count: usize,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let active = self.catalog.filter_type == kind;
        let mut el = h_flex()
            .id(SharedString::from(format!("catalog-type-{}", kind)))
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(11.))
            .rounded(px(13.))
            .cursor_pointer()
            .text_size(px(12.))
            .whitespace_nowrap();
        if active {
            el = el
                .bg(p.accent)
                .border_1()
                .border_color(p.accent)
                .text_color(p.accent_ink);
        } else {
            el = el
                .bg(p.panel)
                .border_1()
                .border_color(p.line2)
                .text_color(p.ink2)
                .hover(move |s| {
                    s.border_color(p.accent.opacity(0.5))
                        .text_color(p.accent_text)
                });
        }
        let kind_owned = kind.to_string();
        el.child(div().font_weight(widgets::W600).child(kind_label(kind)))
            .child(
                div()
                    .font_family(widgets::MONO_FONT)
                    .text_size(px(10.5))
                    .text_color(if active {
                        p.accent_ink.opacity(0.75)
                    } else {
                        p.ink3
                    })
                    .child(modcatalog::format_count(count as u64)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.catalog.filter_type == kind_owned {
                    this.catalog.filter_type.clear();
                } else {
                    this.catalog.filter_type = kind_owned.clone();
                }
                this.catalog.list_sig = u64::MAX;
                this.refresh_catalog_list(cx);
                cx.notify();
            }))
    }

    fn catalog_target_id(&self) -> Option<String> {
        let id = self.active_target();
        self.targets
            .iter()
            .find(|t| t.id == id && !t.dir.is_empty())
            .map(|t| t.id.clone())
    }

    fn catalog_target_label(&self) -> Option<String> {
        self.catalog_target_id()
            .map(|id| trovepal_core::gamedir::target_label_id(&id))
    }
}

fn catalog_thumb_placeholder(m: &CatalogMod, p: &Palette) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(p.thumb)
        .child(
            div()
                .text_size(px(20.))
                .font_weight(widgets::W700)
                .text_color(p.ink3)
                .child(
                    m.name
                        .chars()
                        .next()
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| "?".to_string()),
                ),
        )
        .into_any_element()
}

/// 安装态签名:目标 + 目录数据版本。任一变化(换目标/刷新装载)即重算。
fn install_sig(target: &str, data_rev: u64, mods_rev: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    target.hash(&mut h);
    data_rev.hash(&mut h);
    mods_rev.hash(&mut h);
    h.finish()
}

fn catalog_import_outcome(result: &TmodImportResult, name: &str) -> Result<String, String> {
    if !result.errors.is_empty() {
        return Err(i18n::tf(
            "catalog.importFailed",
            &[result.errors.join("; ")],
        ));
    }
    if !result.failed.is_empty() {
        return Err(i18n::tf(
            "catalog.importFailed",
            &[result.failed.join(", ")],
        ));
    }
    let n = result.imported.len() + result.cfg_imported.len();
    if n == 0 {
        return Err(i18n::t("catalog.importEmpty"));
    }
    if n == 1 {
        Ok(i18n::tf("catalog.downloaded", &[name.to_string()]))
    } else {
        Ok(i18n::tf(
            "catalog.downloadedMany",
            &[modcatalog::format_count(n as u64)],
        ))
    }
}
