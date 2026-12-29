//! 模组管理页。
//!
//! 对齐 mygo `view_mods.go` / `page_mods.go`：目标页签（临时查看）、工具栏
//! （搜索/状态/分类/冲突片/排序）、导入区（大投放卡/紧凑条）、计数头 + 骨架屏、
//! 模组行（冲突红条/标签/作者胶囊/配置槽/Switch/删除浮层）、冲突启用确认浮层。
//!
//! 列表项身份用 `file_name`（域内稳定 ID），不用行号。

pub(crate) use gpui_kit::base::{h_flex, v_flex};
pub(crate) use gpui_kit::component::{
    scroll::ScrollableElement,
    ActiveTheme as _, Theme,
};
pub(crate) use gpui_kit::AppContext as _;
pub(crate) use gpui_kit::prelude::FluentBuilder as _;
pub(crate) use gpui_kit::{
    AnimationExt as _, AnyElement, Context, Div, InteractiveElement as _,
    IntoElement, ParentElement as _, SharedString, Stateful, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
pub(crate) use trovepal_core::i18n;
pub(crate) use trovepal_core::mods::Mod;

pub(crate) use crate::pages::t_or;
pub(crate) use crate::shell::{AppShell, Page};
pub(crate) use crate::theme::Palette;
pub(crate) use crate::widgets::{self, BtnKind};

/// mygo MOD_TAGS：分类筛选的固定顺序。
const MOD_TAGS: [&str; 7] = ["ui", "model", "effect", "texture", "font", "audio", "preset"];

/// 收起行的最小高度，也用作未测量行的滚动条估算（与模组下载页统一 58px 紧凑双行）。
pub(crate) const MOD_ROW_H_BASE: f32 = 58.;

/// 行内元素的稳定 `ElementId`：'static 名称 + `file_name` 的 64 位 FNV。
///
/// 原来每个元素都用 `format!("row-{file_name}")` 生成 id，而这些 id 每帧每行
/// 都要重建（12 行 × 10 个 ≈ 120 次 String 分配/帧），纯属给分配器添堵。
/// 改成 `SharedString`（'static 变体零分配）+ 整数索引后热路径不产生分配。
///
/// 用 file_name 的 hash 而不是行号：筛选/排序/滚动会改变行序，
/// 用行号会让 id 漂移，同一行的 hover / tooltip 状态会跟着乱跳。
fn row_id(name: &'static str, hash: u64) -> gpui_kit::ElementId {
    gpui_kit::ElementId::NamedInteger(name.into(), hash)
}

/// 需要两级区分的 id（标签片、冲突名）：`fnv(file) ^ rotate(fnv(sub))`。
fn row_id2(name: &'static str, file: &str, sub: &str) -> gpui_kit::ElementId {
    gpui_kit::ElementId::NamedInteger(name.into(), fnv1a(file) ^ fnv1a(sub).rotate_left(17))
}

/// FNV-1a 64，截到 63 位（`NamedInteger` 的索引是 u64）。
fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h & 0x7fff_ffff_ffff_ffff
}

/// 列表右侧滚动条覆盖层的宽度（逻辑像素）。
/// 只覆盖轨道本身，避免 Scrollbar 的 bar_hitbox 铺满整个列表（见列表容器的注释）。
const SB_STRIP_W: f32 = 14.;

/// mygo simpleCompare：数字段按数值比较，其余按字节。
fn simple_compare(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut ai, mut bi) = (0, 0);
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    while ai < ab.len() && bi < bb.len() {
        if ab[ai].is_ascii_digit() && bb[bi].is_ascii_digit() {
            // 各吃一整段数字,按数值比
            let mut aj = ai;
            while aj < ab.len() && ab[aj].is_ascii_digit() {
                aj += 1;
            }
            let mut bj = bi;
            while bj < bb.len() && bb[bj].is_ascii_digit() {
                bj += 1;
            }
            let na = a[ai..aj].trim_start_matches('0');
            let nb = b[bi..bj].trim_start_matches('0');
            let ord = na
                .len()
                .cmp(&nb.len())
                .then_with(|| na.cmp(nb))
                .then_with(|| (aj - ai).cmp(&(bj - bi)));
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            ai = aj;
            bi = bj;
        } else {
            if ab[ai] != bb[bi] {
                return ab[ai].cmp(&bb[bi]);
            }
            ai += 1;
            bi += 1;
        }
    }
    (ab.len() - ai).cmp(&(bb.len() - bi))
}

mod cfg;
mod dialogs;
mod list;
mod row;

pub(crate) struct RowText {
    name: SharedString,
    hash: u64,
    date: SharedString,
}

impl RowText {
    fn new(m: &Mod) -> Self {
        Self {
            name: m.file_name.clone().into(),
            hash: fnv1a(&m.file_name),
            date: m.date.clone().into(),
        }
    }
}
mod toolbar;

/// `CfgLine` / `parse_cfg` 是 cfg 面板与表单视图共用的解析层。
/// 配置文件行模型（对齐 web parseCfg:按节解析,未知行保留）。
enum CfgLine {
    Section(String),
    Pair { key: String, value: String },
    Raw(String),
}

fn parse_cfg(content: &str) -> Vec<CfgLine> {
    let mut lines = Vec::new();
    for raw in content.lines() {
        let t = raw.trim();
        if t.starts_with('[') && t.ends_with(']') && t.len() >= 2 {
            lines.push(CfgLine::Section(t[1..t.len() - 1].to_string()));
        } else if let Some((k, v)) = t.split_once('=') {
            if !k.trim().is_empty() && !k.trim_start().starts_with('#') && !k.trim_start().starts_with(';') {
                lines.push(CfgLine::Pair {
                    key: k.trim().to_string(),
                    value: v.to_string(),
                });
                continue;
            }
            lines.push(CfgLine::Raw(raw.to_string()));
        } else {
            lines.push(CfgLine::Raw(raw.to_string()));
        }
    }
    lines
}

impl AppShell {
    /// 完整过滤 + 排序（mygo computeModList）。
    /// 过滤 + 排序后的「行索引」，不是 `Mod` 副本。
    ///
    /// 返回索引而不是 `Vec<Mod>`：调用方（窗口化渲染）只需要读，原来每次都要
    /// clone 全部命中项的 `String` / `Vec<String>` 字段，纯属浪费；索引排序也不必搬数据。
    pub(crate) fn mod_list_indices(&self, cx: &Context<Self>) -> Vec<usize> {
        let q = self.search.read(cx).value().trim().to_lowercase();
        let mods = &self.mods;
        let mut l: Vec<usize> = mods
            .iter()
            .enumerate()
            .filter(|(_, x)| {
                if !q.is_empty()
                    && !x.file_name.to_lowercase().contains(&q)
                    && !x.author.to_lowercase().contains(&q)
                    && !x.description.to_lowercase().contains(&q)
                    && !x.conflicts.iter().any(|c| c.to_lowercase().contains(&q))
                {
                    return false;
                }
                if self.mods_conflict_only && x.conflicts.is_empty() {
                    return false;
                }
                // 「有更新」筛选:只留被 Trovesaurus 反查到且非最新的模组
                // (集合里的键即本地模组名;自装模组不在集合,自然被滤掉)
                if self.mods_update_only
                    && !self
                        .mods_update
                        .as_ref()
                        .map(|m| m.contains_key(&x.file_name))
                        .unwrap_or(false)
                {
                    return false;
                }
                if !self.mods_tag.is_empty() && !x.tags.iter().any(|t| t == &self.mods_tag) {
                    return false;
                }
                if !self.mods_author.is_empty() && x.author != self.mods_author {
                    return false;
                }
                match self.mods_status {
                    1 if !x.enabled => return false,
                    2 if x.enabled => return false,
                    _ => {}
                }
                true
            })
            .map(|(i, _)| i)
            .collect();
        let desc = self.mods_sort_desc;
        if self.mods_sort_name {
            // 纯字节序天然就是「0-9 → A-Z → 中文」(数字 0x30 < 大写 0x41 <
            // 小写/符号 0x5B~0x7A < 中文 0xE4+),不再做字母优先分组——分组
            // 不参与倒序翻转,曾导致降序时中文仍垫底。倒序 = 整体翻转:
            // 中文 → Z-A → 9-0。
            l.sort_by(|&a, &b| {
                let ord = simple_compare(&mods[a].file_name, &mods[b].file_name);
                if desc { ord.reverse() } else { ord }
            });
        } else {
            l.sort_by(|&a, &b| {
                let ord = mods[a].date.cmp(&mods[b].date);
                if desc { ord.reverse() } else { ord }
            });
        }
        l
    }

    pub(super) fn mods_enabled_count(&self) -> usize {
        self.mods.iter().filter(|m| m.enabled).count()
    }

    pub(super) fn mods_disabled_count(&self) -> usize {
        self.mods.len().saturating_sub(self.mods_enabled_count())
    }

    pub(super) fn tag_label(tag: &str) -> String {
        i18n::lookup(&format!("modtag.{tag}")).unwrap_or_else(|| tag.to_string())
    }

    pub(crate) fn page_mods(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();

        if self.targets.is_empty() {
            let header = self.mods_page_header(&p, cx);
            return v_flex()
                .size_full()
                .p_4()
                .child(header)
                .child(widgets::empty_state(
                    &p,
                    "target",
                    i18n::t("mods.noTarget1"),
                    i18n::t("mods.noTarget2"),
                    Some(
                        widgets::button("mods-go-set")
                            .primary()
                            .icon("arrowRight")
                            .label(i18n::t("mods.goSettings"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.switch_page(Page::Settings, cx)
                            }))
                            .into_any_element(),
                    ),
                ))
                .into_any_element();
        }

        crate::shared_ui::mods_page_frame(&p)
            .child(self.mods_controls.read(cx).element(&self.mods_controls, window))
            // 列表 + 右侧固定检查器面板（可收起）
            .child(
                h_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .gap(px(10.))
                    .child(if self.toasts.is_empty() {
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .child(self.mods_viewport.clone())
                            .into_any_element()
                    } else {
                        self.mods_viewport
                            .clone()
                            .cached(
                                gpui_kit::StyleRefinement::default()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .h_full(),
                            )
                            .into_any_element()
                    })
                    .when(self.mods_expanded.is_some(), |el| {
                        el.child(self.mods_detail_strip(&p, cx))
                    }),
            )
            .when(self.mod_delete_ask.is_some(), |el| {
                el.child(self.overlay_mod_delete(&p, cx))
            })
            .when(self.mod_conflict_ask.is_some(), |el| {
                el.child(self.overlay_mod_conflict(&p, cx))
            })
            .into_any_element()
    }

    /// 模组管理底部详情卡片（复用 `shared_ui::mod_detail_strip`，与模组下载完全统一）。
    fn mods_detail_strip(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::StyledImage as _;
        let Some(sel) = self.mods_expanded.as_deref() else {
            return div().into_any_element();
        };
        let Some((idx, m)) = self
            .mods
            .iter()
            .enumerate()
            .find(|(_, x)| x.file_name == sel)
        else {
            return div().into_any_element();
        };
        let name: SharedString = m.file_name.clone().into();
        let hash = fnv1a(&m.file_name);
        let busy = self.busy || self.mod_toggle_busy.contains(&m.file_name);
        let locked = self.game_running;
        let has_update = self
            .mods_update
            .as_ref()
            .map(|u| u.contains_key(&m.file_name))
            .unwrap_or(false);
        let thumb = self
            .mods_inspector_preview
            .as_ref()
            .filter(|(n, _)| n == &m.file_name)
            .map(|(_, img)| img.clone())
            .or_else(|| self.thumbs.get(&idx).cloned().flatten());

        let mut preview = div()
            .id(row_id("mod-strip-prev", hash))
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
        if let Some(img) = thumb {
            let n = name.clone();
            preview = preview
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_preview(n.to_string(), cx)
                }))
                .child(
                    gpui_kit::img(img)
                        .size_full()
                        .object_fit(gpui_kit::ObjectFit::Cover),
                );
        } else {
            preview = preview.child(crate::shared_ui::mod_thumb_placeholder(p, &name));
        }

        let tag_names: Vec<String> = m.tags.iter().map(|t| Self::tag_label(t)).collect();
        let mut meta_parts = Vec::new();
        if !m.author.is_empty() {
            meta_parts.push(m.author.clone());
        }
        if !tag_names.is_empty() {
            meta_parts.push(tag_names.join(" / "));
        }
        if !m.date.is_empty() {
            meta_parts.push(m.date.clone());
        }
        let meta = meta_parts.join(" · ");

        let close_btn = div()
            .id("mod-strip-close-btn")
            .px(px(6.))
            .py(px(2.))
            .rounded(p.radius_sm())
            .text_size(px(11.5))
            .text_color(p.ink3)
            .cursor_pointer()
            .hover(move |s| s.bg(p.hover).text_color(p.ink))
            .on_click(cx.listener(|this, _, _, cx| {
                this.mods_expanded = None;
                cx.notify();
            }))
            .child(i18n::t("mods.collapse"))
            .into_any_element();

        let desc_el = (!m.description.is_empty()).then(|| {
            crate::shared_ui::scroll_desc_box(
                p,
                "mod-strip-desc",
                "mod-strip-desc-sb",
                &self.mods_desc_scroll,
                76.,
                m.description.clone(),
            )
            .into_any_element()
        });

        let extra = (!m.conflicts.is_empty()).then(|| {
            let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Ruby);
            v_flex()
                .w_full()
                .gap(px(6.))
                .px(px(10.))
                .py(px(7.))
                .rounded(p.radius_sm())
                .border_1()
                .border_color(border)
                .bg(bg)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(fg)
                        .child(i18n::tf(
                            "mods.conflictsDetected",
                            &[m.conflicts.len().to_string(), String::new()],
                        )
                        .trim_end_matches(['：', ':', ' '])
                        .to_string()),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .gap(px(5.))
                        .children(m.conflicts.iter().map(|c| {
                            let cname = c.clone();
                            h_flex()
                                .id(row_id2("mod-strip-cf", &name, c))
                                .cursor_pointer()
                                .items_center()
                                .h(px(22.))
                                .px(px(8.))
                                .gap(px(4.))
                                .rounded(px(11.))
                                .border_1()
                                .border_color(p.bad.opacity(0.35))
                                .bg(p.bad.opacity(0.10))
                                .text_color(p.bad_text)
                                .hover(move |s| s.border_color(p.bad).bg(p.bad.opacity(0.18)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.set_mods_search(&cname, window, cx);
                                    if let Some(target_mod) = this
                                        .mods
                                        .iter()
                                        .find(|mm| mm.file_name == cname || mm.file_name.starts_with(&cname))
                                        .map(|mm| mm.file_name.clone())
                                    {
                                        this.mods_expanded = Some(target_mod.clone());
                                        this.mods_inspector_preview = None;
                                        this.load_inspector_preview(target_mod, cx);
                                    }
                                    cx.notify();
                                }))
                                .child(widgets::icon("warn", true, 11.).text_color(p.bad_text))
                                .child(div().text_size(px(11.)).child(c.clone()))
                        })),
                )
                .into_any_element()
        });

        let actions = h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .pt(px(2.))
            .when(m.has_swf, |el| {
                let n1 = name.clone();
                let el = el.child(
                    widgets::button("mod-strip-cfg")
                        .small()
                        .icon("gear")
                        .label(t_or("mods.configManage", "模组配置"))
                        .disabled(busy)
                        .render(p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_mod_config(n1.to_string(), window, cx)
                        })),
                );
                #[cfg(feature = "swf")]
                let el = {
                    let n2 = name.clone();
                    el.child(
                        widgets::button("mod-strip-swf")
                            .small()
                            .label(i18n::t("mods.swfTools"))
                            .disabled(busy)
                            .render(p)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_mod_swf(&n2, window, cx)
                            })),
                    )
                };
                el
            })
            .child({
                let n_ins = name.clone();
                widgets::button("mod-strip-inspect")
                    .small()
                    .icon("box")
                    .label(i18n::t("mods.inspectMod"))
                    .disabled(busy)
                    .render(p)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_mod_inspect(&n_ins, window, cx)
                    }))
            })
            .when(has_update, |el| {
                let mod_name = m.file_name.clone();
                el.child(
                    widgets::button("mod-strip-upd")
                        .small()
                        .primary()
                        .icon("download")
                        .label(i18n::t("mods.goUpdate"))
                        .render(p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(id) = this
                                .mods_update
                                .as_ref()
                                .and_then(|u| u.get(&mod_name))
                                .cloned()
                            {
                                this.catalog.expanded_id = Some(id);
                            }
                            this.jump_to_catalog_update(mod_name.clone(), window, cx);
                        })),
                )
            })
            .child(div().flex_1())
            .child({
                let n = name.clone();
                widgets::button("mod-strip-del")
                    .small()
                    .danger()
                    .icon("trash")
                    .label(i18n::t("mods.deleteEllipsis"))
                    .disabled(locked || busy)
                    .render(p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.mod_delete_ask = Some(n.to_string());
                        cx.notify();
                    }))
            })
            .into_any_element();

        crate::shared_ui::mod_detail_strip(
            p,
            preview.into_any_element(),
            m.file_name.clone(),
            meta,
            "mod-strip-close",
            close_btn,
            desc_el,
            extra,
            actions,
        )
        .into_any_element()
    }

    fn mods_page_header(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        crate::pages::page_header_with_actions(
            p,
            i18n::t("nav.mods"),
            i18n::t("mods.subtitle"),
            "mods",
            Some(self.mods_header_actions(p, cx)),
        )
    }

    pub(crate) fn mods_controls_content(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        measured: crate::shell::ControlsMeasurement,
    ) -> AnyElement {
        let p = self.palette();
        let header = self.mods_page_header(&p, cx);
        // 入场动画的上边距逐帧改变，最后一个区域落位后才记录真实高度。
        let ready = std::rc::Rc::new(std::cell::Cell::new(false));
        let settled = ready.clone();
        v_flex().relative().w_full().flex_none().gap(px(6.))
            .child(crate::pages::stagger("mods", 0, header))
            .child(crate::pages::stagger("mods", 1, div().child(self.notice(cx))))
            .when(self.elevated, |el| {
                let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Amber);
                el.child(crate::pages::stagger(
                    "mods",
                    4,
                    h_flex().child(widgets::badge(
                        &p,
                        i18n::t("mods.elevatedHint"),
                        fg,
                        border,
                        bg,
                        false,
                        false,
                    )),
                ))
            })
            .child(crate::pages::stagger_inner(
                "mods",
                5,
                self.mods_toolbar(&p, window, cx),
                move || settled.set(true),
            ))
            .child(
                gpui_kit::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        if ready.get() {
                            measured.set(Some(crate::shell::ControlsSize::new(window, bounds.size.height)));
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }

    /// 页头右侧动作：模组配置管理 + 打开目录。
    pub(super) fn mods_header_actions(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let cfg_count = self.mods.iter().filter(|m| m.has_config).count();
        h_flex()
            .gap(px(7.))
            .items_center()
            .child(widgets::segmented(
                p,
                "mods-view-mode",
                vec![
                    widgets::seg_opt("list", crate::pages::t_or("mods.viewList", "列表")),
                    widgets::seg_opt("grid", crate::pages::t_or("mods.viewGrid", "网格")),
                ],
                if self.mods_view_grid { "grid" } else { "list" },
                true,
                |this, id, _window, cx| {
                    this.mods_view_grid = id == "grid";
                    cx.notify();
                },
                cx,
            ))
            .child(
                widgets::button("mods-import-hdr")
                    .primary()
                    .icon("upload")
                    .label(i18n::t("mods.importBtn"))
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.import_via_dialog(cx))),
            )
            .child(
                widgets::button("mods-cfg-mgr")
                    .icon("gear")
                    .label(i18n::t("mods.configManage"))
                    .tip(i18n::t("mods.configManageTip"))
                    .disabled(cfg_count == 0)
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        // web 同款：打开配置管理器列表弹窗
                        this.cfg_mgr_open = true;
                        cx.notify();
                    })),
            )
            .child(
                widgets::button("mods-open-dir")
                    .icon("folder")
                    .label(i18n::t("mods.openDir"))
                    .disabled(self.mods_effective_target().is_empty())
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.open_dir_of_mods(cx))),
            )
            .into_any_element()
    }

    /// 骨架屏 3 行（Thumb 色块；高光扫过无渐变 API,用透明度呼吸近似）。
    pub(super) fn mods_skeleton(&self, p: &Palette) -> Div {
        let thumb = p.thumb;
        v_flex()
            .w_full()
            .overflow_hidden()
            .relative()
            .children((0..3).map(|i| {
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(12.))
                    .py(px(7.))
                    .px(px(14.))
                    .min_h(px(58.))
                    .border_t_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .size(px(38.))
                            .rounded(px(7.))
                            .bg(thumb)
                            .flex_none(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .gap(px(6.))
                            .child(
                                div()
                                    .h(px(11.))
                                    .w(gpui_kit::relative(0.46 + i as f32 * 0.14))
                                    .rounded(px(3.))
                                    .bg(thumb),
                            )
                            .child(
                                div()
                                    .h(px(9.))
                                    .w(gpui_kit::relative(0.24 + i as f32 * 0.06))
                                    .rounded(px(3.))
                                    .bg(thumb),
                            ),
                    )
                    .child(
                        div()
                            .size(px(34.))
                            .h(px(19.))
                            .w(px(34.))
                            .rounded(px(10.))
                            .bg(thumb),
                    )
                    .into_any_element()
            }))
            .when(crate::theme::motion_enabled(), |el| el.child(
                // 高光扫过（45% 宽渐变条循环）
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(gpui_kit::relative(0.45))
                    .bg(p.line.opacity(0.18))
                    .with_animation(
                        "skeleton-shine",
                        gpui_kit::Animation::new(std::time::Duration::from_millis(1500)).repeat(),
                        |el, v| el.left(gpui_kit::relative(-0.45 + v as f32 * 1.45)),
                    )
            ))
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    /// 排序语义(用户定稿):默认 0-9 → A-Z → 中文;倒序整体翻转。
    /// 字节序天然满足:数字 0x30 < 大写 0x41 < 中文 0xE4+。
    #[test]
    fn simple_compare_bytes_put_digits_first_and_cjk_last() {
        assert_eq!(simple_compare("9mm", "Arcane"), Ordering::Less);
        assert_eq!(simple_compare("Zeta", "中文显示UI界面"), Ordering::Less);
        assert_eq!(simple_compare("中文模组", "Arcane"), Ordering::Greater);
        assert_eq!(simple_compare("", "中文"), Ordering::Less);
    }

    #[test]
    fn simple_compare_orders_digit_runs_numerically() {
        // 关键行为：数字段按数值比，不是按字节序（否则 "10" < "9"）
        assert_eq!(simple_compare("mod2", "mod10"), Ordering::Less);
        assert_eq!(simple_compare("mod10", "mod9"), Ordering::Greater);
        // 前导零视为同值，但更长的那段排后面（稳定且可预期）
        assert_eq!(simple_compare("mod007", "mod7"), Ordering::Greater);
    }

    #[test]
    fn simple_compare_falls_back_to_bytes() {
        assert_eq!(simple_compare("abc", "abd"), Ordering::Less);
        assert_eq!(simple_compare("abc", "abc"), Ordering::Equal);
        // 前缀短的排前面
        assert_eq!(simple_compare("abc", "abcd"), Ordering::Less);
    }

    #[test]
    fn fnv1a_is_stable_and_distinct() {
        // 稳定性是 ElementId 正确性的前提：同一文件每帧必须算出同一个 id，
        // 否则 hover / tooltip 状态会每帧丢失。
        assert_eq!(fnv1a("Dragon.tmod"), fnv1a("Dragon.tmod"));
        assert_ne!(fnv1a("Dragon.tmod"), fnv1a("dragon.tmod"));
        // 取 63 位：不会因为高位为 1 在 NamedInteger 里产生歧义
        assert_eq!(fnv1a("x") >> 63, 0);
    }

    #[test]
    fn row_id2_separates_sub_keys() {
        // 同一行内不同标签片必须得到不同 id
        assert_ne!(
            fnv1a("a.tmod") ^ fnv1a("ui").rotate_left(17),
            fnv1a("a.tmod") ^ fnv1a("model").rotate_left(17)
        );
    }
}
