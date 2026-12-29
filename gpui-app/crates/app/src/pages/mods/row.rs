//! 模组行：缩略图 / 名称 / 标签 / 作者 / 配置槽 / 开关 / 删除钮，以及展开明细。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 模组行（mygo modRow）。
    pub(super) fn mod_row<'b>(
        &'b self,
        index: usize,
        m: &'b Mod,
        p: &'b Palette,
        theme: &'b Theme,
        cx: &mut Context<AppShell>,
    ) -> AnyElement {
        let prism = p.is_prism();
        let dark = theme.mode == gpui_kit::component::ThemeMode::Dark;
        let text = &self.row_text[&index];
        let file_name = &text.name;
        let enabled = m.enabled;
        let busy = self.busy || self.mod_toggle_busy.contains(&m.file_name);
        let conflicts_open = self.mods_conflicts_open.as_deref() == Some(m.file_name.as_str());
        let locked = self.game_running;

        let expanded = self.mods_expanded.as_deref() == Some(m.file_name.as_str());
        let mut row = crate::shared_ui::mod_row(
            p, row_id("mod-row", text.hash), enabled, false,
            conflicts_open, MOD_ROW_H_BASE,
        )
        .when(expanded, |el| el.bg(p.accent_soft));
        // 缩略图（web prism .mrow .thumb 46px / refined 38px）
        let thumb = self.thumbs.get(&index).cloned().flatten();
        let mut thumb_box = crate::shared_ui::mod_thumb(p, row_id("mod-thumb", text.hash));
        if thumb.is_some() {
            thumb_box = thumb_box
                .cursor_pointer()
                .hover(move |s| s.border_color(p.accent.opacity(0.5)))
                .on_click(cx.listener({
                    let n = file_name.clone();
                    move |this, _, _, cx| this.open_preview(n.to_string(), cx)
                }));
        }
        let thumb_el: AnyElement = match (&thumb, prism) {
            (Some(img), _) => gpui_kit::img(img.clone()).size_full().into_any_element(),
            (None, _) => crate::shared_ui::mod_thumb_placeholder(p, file_name).into_any_element(),
        };
        let thumb_box = crate::widgets::with_tip(
            thumb_box.child(thumb_el),
            if thumb.is_some() {
                crate::pages::t_shared("modrow.viewPreview")
            } else {
                crate::pages::t_shared("modrow.noPreview")
            },
        );

        // 名称行:名称 + 标签 chips + 冲突片（描述已常显在行内,不再点名称展开）
        let name_row = h_flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(widgets::W600)
                    .text_color(if enabled { p.ink } else { p.ink3 })
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(file_name.clone()),
            )
            .children(m.tags.iter().map(|t| {
                let tag = t.clone();
                let selected = self.mods_tag == *t;
                crate::shared_ui::mod_tag_pill(
                    p,
                    row_id2("mod-rowtag", file_name, t),
                    Self::tag_label(t),
                    selected,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if this.mods_tag == tag {
                        this.mods_tag.clear();
                    } else {
                        this.mods_tag = tag.clone();
                    }
                    cx.notify();
                }))
            }))
            .when(!m.conflicts.is_empty(), |el| {
                let n = m.conflicts.len();
                let cf = file_name.clone();
                el.child(
                    // 冲突片:点击展开/收起明细
                    crate::widgets::with_tip(
                        div()
                            .id(row_id("mod-cf", text.hash))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(6.))
                            .h(px(22.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            // 对齐 web .mod-conflict-btn:常态红描边+红字,展开转实心红
                            .text_color(if conflicts_open {
                                if dark { p.panel } else { gpui_kit::white() }
                            } else {
                                p.bad_text
                            })
                            .border_1()
                            .border_color(p.bad)
                            .bg(if conflicts_open {
                                p.bad
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .hover(move |s| s.bg(p.bad.opacity(0.15)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.mods_conflicts_open =
                                    if this.mods_conflicts_open.as_deref() == Some(cf.as_ref()) {
                                        None
                                    } else {
                                        Some(cf.to_string())
                                    };
                                cx.notify();
                            }))
                            .child(widgets::icon("warn", !prism, 11.).text_color(
                                if conflicts_open {
                                    if dark { p.panel } else { gpui_kit::white() }
                                } else {
                                    p.bad_text
                                },
                            ))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(widgets::W550)
                                    .child(i18n::tf("modrow.conflicts", &[n.to_string()])),
                            ),
                        i18n::t("modrow.conflictTip"),
                    ),
                )
            });

        // 元信息行:作者胶囊 + 日期
        let mut meta_row = h_flex().items_center().gap(px(6.));
        if !m.author.is_empty() {
            let author = m.author.clone();
            meta_row = meta_row.child(self.mods_chip(
                p,
                row_id("mod-author", text.hash),
                author.clone(),
                self.mods_author == author,
                false,
                move |this, cx| {
                    cx.stop_propagation();
                    if this.mods_author == author {
                        this.mods_author.clear();
                    } else {
                        this.mods_author = author.clone();
                    }
                    cx.notify();
                },
                cx,
            ));
        } else {
            meta_row = meta_row.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child(crate::pages::t_shared("modrow.unknownAuthor")),
            );
        }
        if !m.date.is_empty() {
            meta_row = meta_row.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child("·"),
            ).child(
                div()
                    .font_family(widgets::MONO_FONT)
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child(text.date.clone()),
            );
        }
        // 「有更新」:哈希被 Trovesaurus 反查到且非最新才显示——
        // 自装模组(哈希与全版本库都对不上)永不接入更新提示。
        // 点击跳到目录页并预填该模组搜索,直接看到带「更新」按钮的行
        if self.mods_update.as_ref().map(|s| s.contains_key(&m.file_name)).unwrap_or(false) {
            let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Amber);
            let badge = widgets::badge(p, crate::pages::t_shared("mods.hasUpdate"), fg, border, bg, false, true);
            let upd_stem = file_name.clone();
            meta_row = meta_row.child(crate::widgets::with_tip(
                div()
                    .id(row_id2("mod-upd", file_name, "u"))
                    .cursor_pointer()
                    .hover(move |s| s.opacity(0.85))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.jump_to_catalog_update(upd_stem.to_string(), window, cx);
                    }))
                    .child(badge),
                crate::pages::t_shared("mods.hasUpdateTip"),
            ));
        }

        // 行操作区：配置 / SWF 工具 / 删除 + 核心开关，带语义底色与描边便于区分
        let actions = h_flex()
            .items_center()
            .gap(px(5.))
            .flex_none()
            .when(m.has_swf, |el| {
                let n_cfg = file_name.clone();
                let el = el.child(crate::widgets::with_tip(
                    widgets::button(row_id2("mod-cfg", file_name, "c"))
                        .small()
                        .icon("gear")
                        .disabled(busy)
                        .render(p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_mod_config(n_cfg.to_string(), window, cx);
                        })),
                    t_or("mods.configManage", "模组配置"),
                ));
                #[cfg(feature = "swf")]
                let el = {
                    let n_swf = file_name.clone();
                    el.child(crate::widgets::with_tip(
                        widgets::button(row_id2("mod-swf", file_name, "s"))
                            .small()
                            .label("SWF")
                            .disabled(busy)
                            .render(p)
                            .bg(p.sky.opacity(0.12))
                            .border_color(p.sky.opacity(0.35))
                            .text_color(p.sky_text)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_mod_swf(&n_swf, window, cx);
                            })),
                        i18n::t("mods.swfTools"),
                    ))
                };
                el
            })
            .child({
                let n_ins = file_name.clone();
                crate::widgets::with_tip(
                    widgets::button(row_id2("mod-inspect", file_name, "i"))
                        .small()
                        .icon("box")
                        .disabled(busy)
                        .render(p)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_mod_inspect(&n_ins, window, cx);
                        })),
                    i18n::t("mods.inspectMod"),
                )
            })
            .child({
                let n_del = file_name.clone();
                crate::widgets::with_tip(
                    widgets::button(row_id2("mod-del", file_name, "d"))
                        .small()
                        .icon("trash")
                        .disabled(locked || busy)
                        .render(p)
                        .bg(p.bad.opacity(0.12))
                        .border_color(p.bad.opacity(0.35))
                        .text_color(p.bad_text)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mod_delete_ask = Some(n_del.to_string());
                            cx.notify();
                        })),
                    i18n::t("common.delete"),
                )
            })
            .child({
                let n = file_name.clone();
                let tip = if enabled {
                    crate::pages::t_shared("mods.disableTip")
                } else {
                    crate::pages::t_shared("mods.enableTip")
                };
                div().pl(px(4.)).child(crate::widgets::with_tip(
                    widgets::toggle(
                        p,
                        row_id("mod-sw", text.hash),
                        enabled,
                        locked || busy,
                        true,
                        move |this, on, cx| this.toggle_mod(n.to_string(), on, cx),
                        cx,
                    ),
                    tip,
                ))
            });

        // 仅标题/作者信息区空白处触发原地展开，避免点标签/冲突/开关/展开卡片时误触收起
        let info_col = v_flex()
            .id(row_id("mod-info", text.hash))
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .cursor_pointer()
            .on_click(cx.listener({
                let n = file_name.to_string();
                move |this, _, _, cx| {
                    if this.mods_expanded.as_deref() == Some(n.as_str()) {
                        this.mods_expanded = None;
                        this.mods_inspector_preview = None;
                    } else {
                        this.mods_expanded = Some(n.clone());
                        this.mods_inspector_preview = None;
                        this.load_inspector_preview(n.clone(), cx);
                    }
                    cx.notify();
                }
            }))
            .child(name_row)
            .child(meta_row);

        let body = h_flex()
            .w_full()
            .items_center()
            .gap(px(10.))
            .child(thumb_box)
            .child(info_col)
            .child(actions);

        row = row.child(body);


        // 冲突明细展开盒:行级垂直块,向下推开后续行(对齐 web 0fr→1fr 下推)
        if conflicts_open {
            row = row.child(
                v_flex()
                    .w_full()
                    .mt(px(6.))
                    .py(px(7.))
                    .px(px(9.))
                    .rounded(px(if prism { 10. } else { 5. }))
                    .bg(p.panel2)
                    .border_1()
                    .border_color(p.line)
                    // 对齐 web .mod-conflict-list/.mod-conflict-item:胶囊 + ⚠,
                    // 点按设为搜索词并收起
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .children(m.conflicts.iter().map(|c| {
                                let name = c.clone();
                                h_flex()
                                    .id(row_id2("mod-cfname", file_name, c))
                                    .cursor_pointer()
                                    .items_center()
                                    .h(px(22.))
                                    .px(px(9.))
                                    .gap(px(4.))
                                    .rounded(px(11.))
                                    .border_1()
                                    .border_color(p.bad.opacity(0.35))
                                    .bg(p.bad.opacity(0.08))
                                    .text_color(p.bad_text)
                                    .hover(move |s| s.border_color(p.bad))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_mods_search(&name, window, cx);
                                        this.mods_conflicts_open = None;
                                        cx.notify();
                                    }))
                                    .child(widgets::icon("warn", !prism, 11.).text_color(p.bad_text))
                                    .child(
                                        div().text_size(px(11.)).child(c.clone()),
                                    )
                            })),
                    ),
            );
        }

        row.into_any_element()
    }
}
