//! 模组页工具栏：目标页签栏、导入区、筛选条、冲突片与通用 chip。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 工具栏卡：搜索 + 状态/分类 + 冲突片 + 排序 + 刷新；作者筛选条。
    pub(super) fn mods_toolbar(
        &self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let boxel = crate::shared_ui::mods_toolbar(p);
        // 分类 chips（全部 + 7 标签；换行）
        let mut tag_row = h_flex().w_full().flex_wrap().gap(px(5.)).child(
            self.mods_chip(
                p,
                "tag-all",
                i18n::t("mods.tagAll"),
                self.mods_tag.is_empty(),
                false,
                |this, cx| {
                    this.mods_tag.clear();
                    cx.notify();
                },
                cx,
            ),
        );
        for t in MOD_TAGS {
            let label = Self::tag_label(t);
            tag_row = tag_row.child(self.mods_chip(
                p,
                SharedString::from(format!("tag-{t}")),
                label,
                self.mods_tag == t,
                false,
                move |this, cx| {
                    if this.mods_tag == t {
                        this.mods_tag.clear();
                    } else {
                        this.mods_tag = t.to_string();
                    }
                    cx.notify();
                },
                cx,
            ));
        }

        // 状态分段
        let status_opts = vec![
            widgets::seg_opt("all", i18n::t("mods.statusAll")),
            widgets::seg_opt(
                "on",
                i18n::tf("mods.statusOn", &[self.mods_enabled_count().to_string()]),
            ),
            widgets::seg_opt(
                "off",
                i18n::tf("mods.statusOff", &[self.mods_disabled_count().to_string()]),
            ),
        ];
        let status_active = match self.mods_status {
            1 => "on",
            2 => "off",
            _ => "all",
        };

        // 排序分段（标签带方向箭头）
        let arrow = if self.mods_sort_desc { "↓" } else { "↑" };
        let name_label = if self.mods_sort_name {
            format!("{} {}", i18n::t("mods.sortName"), arrow)
        } else {
            i18n::t("mods.sortName")
        };
        let date_label = if !self.mods_sort_name {
            format!("{} {}", i18n::t("mods.sortDate"), arrow)
        } else {
            i18n::t("mods.sortDate")
        };
        let sort_opts = vec![
            widgets::seg_opt("name", name_label),
            widgets::seg_opt("date", date_label),
        ];
        let sort_active = if self.mods_sort_name { "name" } else { "date" };

        boxel
            .child(crate::shared_ui::mods_toolbar_row(
                widgets::input_shell(
                    p, widgets::input_focused(self.search.clone(), cx, window),
                    gpui_kit::component::input::Input::new(&self.search)
                        .cleanable(true).focus_bordered(false),
                ).into_any_element(),
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .flex_1()
                            .child(widgets::segmented(
                                p,
                                "mod-status",
                                status_opts,
                                status_active,
                                true,
                                |this, id, _window, cx| {
                                    this.mods_status = match id {
                                        "on" => 1,
                                        "off" => 2,
                                        _ => 0,
                                    };
                                    cx.notify();
                                },
                                cx,
                            ))
                            // 冲突片
                            .child(self.mods_conflict_chip(p, cx))
                            // 「有更新」筛选片(右上角数量角标)
                            .child(self.mods_update_chip(p, cx))
                            .child(div().flex_1())
                            .child(widgets::segmented(
                                p,
                                "mod-sort",
                                sort_opts,
                                sort_active,
                                true,
                                |this, id, _window, cx| this.select_mod_sort(id, cx),
                                cx,
                            ))
                            .child(widgets::icon_button(
                                p,
                                "mods-refresh",
                                "refresh",
                                i18n::t("mods.refresh"),
                                self.mods_effective_target().is_empty() || self.busy,
                                |this, _w, cx| {
                                    this.service.invalidate_mod_index();
                                    this.preview_cache = Default::default();
                                    this.reload_mods(cx);
                                },
                                cx,
                            )).into_any_element(),
            ))
            .child(tag_row)
            .when(!self.mods_author.is_empty(), |el| {
                let author = self.mods_author.clone();
                el.child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.mods_chip(
                            p,
                            "author-chip",
                            i18n::tf("mods.authorFilter", &[author]),
                            true,
                            true,
                            |this, cx| {
                                this.mods_author.clear();
                                cx.notify();
                            },
                            cx,
                        ))
                        .child(widgets::link(
                            p,
                            "clear-filters",
                            i18n::t("mods.clearFilters"),
                            false,
                            |this, window, cx| this.clear_mod_filters(window, cx),
                            cx,
                        )),
                )
            })
    }

    /// 冲突切换片（mygo conflict-chip）。
    pub(super) fn mods_conflict_chip(&self, p: &Palette, cx: &mut Context<Self>) -> Stateful<gpui_kit::Div> {
        let prism = p.is_prism();
        let active = self.mods_conflict_only;
        let mut chip = h_flex()
            .id("conflict-chip")
            .items_center()
            .h(px(26.))
            .px(px(9.))
            .rounded(px(6.))
            .cursor_pointer()
            // 未激活时保持中性（原来静止态就是红色，和"已筛选冲突"分不清）；
            // 悬停提示语义、激活才上警告色。
            .text_color(p.ink3)
            .border_1()
            .border_color(p.line)
            .bg(p.input)
            .hover(move |s| s.border_color(p.bad.opacity(0.45)).text_color(p.bad_text));
        if active {
            chip = if prism {
                chip.bg(p.tint_coral)
                    .border_2()
                    .border_color(p.line2)
                    .text_color(p.bad_text)
            } else {
                chip.text_color(p.bad_text)
                    .border_color(p.bad.opacity(0.4))
                    .bg(p.bad.opacity(0.08))
            };
        }
        let tone = if active { p.bad_text } else { p.ink3 };
        let chip = crate::widgets::with_tip(chip, crate::pages::t_shared("mods.conflictChipTip"))
            .child(
                // 警告三角用图标而不是文案里的 "⚠"：文本里的 U+26A0 会被系统彩色 emoji
                // 字体接管，颜色不跟随皮肤/状态，看起来永远像"已告警"。
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(crate::widgets::icon("warn", !prism, 12.).text_color(tone))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(widgets::W550)
                            .text_color(tone)
                            .whitespace_nowrap()
                            .child(crate::pages::t_shared("mods.conflictChip")),
                    ),
            );
        chip.on_click(cx.listener(|this, _, _, cx| {
            this.mods_conflict_only = !this.mods_conflict_only;
            cx.notify();
        }))
    }

    /// 「有更新」筛选片(仿冲突片):点击只显示 Trovesaurus 有新版本的模组;
    /// **右上角数量角标** = 有更新的模组数(集合就绪且 >0 才显示)。
    pub(super) fn mods_update_chip(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let prism = p.is_prism();
        let active = self.mods_update_only;
        let count = self.mods_update.as_ref().map(|m| m.len()).unwrap_or(0);
        let ready = self.mods_update.is_some();
        let mut chip = h_flex()
            .id("update-chip")
            .items_center()
            .h(px(26.))
            .px(px(9.))
            .rounded(px(6.))
            .cursor_pointer()
            // 未激活保持中性;激活上琥珀(与行内「有更新」徽章同语义)
            .text_color(p.ink3)
            .border_1()
            .border_color(p.line)
            .bg(p.input)
            .hover(move |s| s.border_color(p.warn.opacity(0.45)).text_color(p.warn));
        if active {
            chip = if prism {
                chip.bg(p.tint_sun)
                    .border_2()
                    .border_color(p.line2)
                    .text_color(p.warn)
            } else {
                chip.text_color(p.warn)
                    .border_color(p.warn.opacity(0.4))
                    .bg(p.warn.opacity(0.08))
            };
        }
        let tone = if active { p.warn } else { p.ink3 };
        let chip = crate::widgets::with_tip(chip, crate::pages::t_shared("mods.updateFilterTip"))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .child(crate::widgets::icon("refresh", !prism, 12.).text_color(tone))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(widgets::W550)
                            .text_color(tone)
                            .whitespace_nowrap()
                            .child(crate::pages::t_shared("mods.hasUpdate")),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.mods_update_only = !this.mods_update_only;
                cx.notify();
            }));
        // 右上角数量角标:压在片右上角的小圆泡(集合就绪且 >0 才显示)
        div()
            .relative()
            .mr(px(6.))
            .child(chip)
            .when(ready && count > 0, |el| {
                let bubble_bg = p.accent;
                let bubble_ink = p.accent_ink;
                el.child(
                    div()
                        .absolute()
                        .top(px(-7.))
                        .right(px(-10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .min_w(px(16.))
                                .h(px(16.))
                                .px(px(4.))
                                .rounded(px(8.))
                                .bg(bubble_bg)
                                .child(
                                    div()
                                        .font_family(widgets::MONO_FONT)
                                        .text_size(px(10.))
                                        .font_weight(widgets::W700)
                                        .text_color(bubble_ink)
                                        .child(count.to_string()),
                                ),
                        ),
                )
            })
    }

    /// 通用小片（分类/作者）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mods_chip(
        &self,
        p: &Palette,
        key: impl Into<gpui_kit::ElementId>,
        label: String,
        active: bool,
        closable: bool,
        on_click: impl Fn(&mut AppShell, &mut Context<AppShell>) + 'static,
        cx: &mut Context<AppShell>,
    ) -> Stateful<gpui_kit::Div> {
        crate::shared_ui::mods_chip(p, key.into(), label, active, closable)
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
    }
}
