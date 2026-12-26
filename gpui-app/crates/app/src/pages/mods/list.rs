//! 模组列表容器：窗口化渲染（只建可见行）+ 常显滚动条。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 列表右侧滚动条覆盖层。
    ///
    /// 覆盖层只占右侧 SB_STRIP_W 宽,不能用 inset_0:
    /// Scrollbar::paint 里有 `set_cursor_style(CursorStyle::default(), &bar_hitbox)`,
    /// 而 bar_hitbox 等于自身 bounds(style 是 absolute + size(relative(1.))),
    /// 铺满整块会把列表里所有行/按钮的光标强行压成箭头(行本来设了 cursor_pointer)。
    /// 收窄到轨道宽度后:视觉与原来一致(滚动条本来就贴右),光标与命中区也不再外溢。
    /// 轨道背景必须透明:默认 theme 给 track 一个比行背景亮的底色,
    /// 常显模式下会在行的右边缘画出一条贯穿全高的色带,看起来像
    /// 「列表旁边多了一列」。只留 thumb,轨道交给行的背景自然衔接。
    fn mods_scrollbar_overlay(&self) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(SB_STRIP_W))
            .child(
                gpui_kit::base::Scrollbar::new(&self.mods_scroll)
                    .id("mod-rows-sb")
                    .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                    .mode(gpui_kit::base::ScrollbarMode::Always)
                    .viewport_from_layout()
                    .styles(|s| {
                        s.track(|t| t.bg(gpui_kit::transparent_black()))
                            .track_hover(|t| t.bg(gpui_kit::transparent_black()))
                            .track_active(|t| t.bg(gpui_kit::transparent_black()))
                    }),
            )
    }

    /// 列表面板：计数头 + 骨架/空/无匹配/行。
    pub(crate) fn mods_list_panel(
        &self,
        p: &Palette,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<Div> {
        let mut panel = crate::shared_ui::mods_list_frame(p);

        // 计数头
        let filters_active = self.mods_filters_active(cx);
        let total = self.mods.len();
        // 过滤+排序只算一次：原来计数头和行列表各算一次，等于每帧两次 clone+sort
        // 用缓存（`AppShell::refresh_mods_list` 按签名重算），不再每帧过滤+排序
        let list = &self.mods_list_cache;
        let shown = list.len();
        let count_text = if filters_active {
            i18n::tf("mods.showingOf", &[shown.to_string(), total.to_string()])
        } else {
            i18n::tf("mods.showingAll", &[total.to_string()])
        };
        panel = panel.child(
            crate::shared_ui::mods_list_count(p, count_text)
                .when(filters_active, |el| {
                    el.child(widgets::link(
                        p,
                        "clear-2",
                        i18n::t("mods.clearFilters"),
                        false,
                        |this, window, cx| this.clear_mod_filters(window, cx),
                        cx,
                    ))
                }),
        );

        if self.mods_loading && self.mods.is_empty() {
            panel = panel.child(self.mods_skeleton(p));
        } else if self.mods.is_empty() {
            panel = panel.child(widgets::empty_state(
                p,
                "mods",
                "",
                i18n::t("mods.emptyA"),
                Some(
                    widgets::button("import-empty")
                        .primary()
                        .icon("upload")
                        .label(i18n::t("mods.importBtn"))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.import_via_dialog(cx)))
                        .into_any_element(),
                ),
            ));
        } else if shown == 0 {
            panel = panel.child(widgets::empty_state(
                p,
                "search",
                i18n::t("mods.noMatch"),
                i18n::t("mods.noMatchHint"),
                Some(
                    widgets::button("clear-3")
                        .icon("close")
                        .label(i18n::t("mods.clearFilters"))
                        .render(p)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_mod_filters(window, cx)
                        }))
                        .into_any_element(),
                ),
            ));
        } else if self.mods_view_grid {
            use gpui_kit::StyledImage as _;
            let mut grid = h_flex()
                .w_full()
                .flex_wrap()
                .items_start()
                .gap(px(10.))
                .p(px(12.));
            for &index in list.iter() {
                let m = &self.mods[index];
                let name: SharedString = m.file_name.clone().into();
                let hash = fnv1a(&m.file_name);
                let enabled = m.enabled;
                let locked = self.game_running;
                let busy = self.busy || self.mod_toggle_busy.contains(&m.file_name);
                let thumb = self.thumbs.get(&index).cloned().flatten();
                let expanded = self.mods_expanded.as_deref() == Some(m.file_name.as_str());

                let mut cover = div()
                    .w_full()
                    .h(px(100.))
                    .bg(p.bg)
                    .border_b_1()
                    .border_color(p.line)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center();
                if let Some(img) = thumb {
                    cover = cover.child(
                        gpui_kit::img(img)
                            .size_full()
                            .object_fit(gpui_kit::ObjectFit::Cover),
                    );
                } else {
                    cover = cover.child(crate::shared_ui::mod_thumb_placeholder(p, &name));
                }

                let card = v_flex()
                    .id(row_id("mod-grid-card", hash))
                    .w(px(276.))
                    .rounded(p.radius())
                    .border_1()
                    .border_color(if expanded { p.accent } else { p.line })
                    .bg(if expanded { p.accent_soft } else { p.panel2 })
                    .overflow_hidden()
                    .cursor_pointer()
                    .hover(move |s| s.border_color(p.accent))
                    .on_click(cx.listener({
                        let n = m.file_name.clone();
                        move |this, _, _, cx| {
                            if this.mods_expanded.as_deref() == Some(n.as_str()) {
                                this.mods_expanded = None;
                            } else {
                                this.mods_expanded = Some(n.clone());
                            }
                            cx.notify();
                        }
                    }))
                    .child(cover)
                    .child(
                        v_flex()
                            .p(px(10.))
                            .gap(px(6.))
                            .child(
                                h_flex()
                                    .items_start()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(1.))
                                            .child(
                                                div()
                                                    .text_size(px(12.5))
                                                    .font_weight(widgets::W600)
                                                    .text_color(if enabled { p.ink } else { p.ink3 })
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .child(name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(p.ink3)
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .child(if m.author.is_empty() {
                                                        m.date.clone()
                                                    } else {
                                                        m.author.clone()
                                                    }),
                                            ),
                                    )
                                    .child({
                                        let n = name.clone();
                                        widgets::toggle(
                                            p,
                                            row_id("mod-grid-sw", hash),
                                            enabled,
                                            locked || busy,
                                            false,
                                            move |this, on, cx| this.toggle_mod(n.to_string(), on, cx),
                                            cx,
                                        )
                                    }),
                            ),
                    );
                grid = grid.child(card);
            }
            panel = panel.child(
                div()
                    .id("mod-grid-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scroll()
                    .child(grid),
            );
        } else {
            let p = p.clone();
            let theme = theme.clone();
            let list_ixs = list.clone();
            let shell = cx.entity();
            let scroll = self.mods_scroll.clone();
            let previous_width = scroll.viewport_bounds().size.width;
            panel = panel.child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("mod-rows")
                            .size_full()
                            .pr(px(SB_STRIP_W))
                            .child(
                                gpui_kit::gpui::list(self.mods_scroll.clone(), move |ix, _, cx| {
                                    shell.update(cx, |this, cx| {
                                        let index = list_ixs[ix];
                                        let m = &this.mods[index];
                                        this.row_text.entry(index).or_insert_with(|| RowText::new(m));
                                        this.mod_row(index, m, &p, &theme, cx)
                                    })
                                })
                                .size_full(),
                            ),
                    )
                    .child(self.mods_scrollbar_overlay())
                    .child(
                        gpui_kit::canvas(
                            |_, _, _| (),
                            move |_, _, window, cx| {
                                // GPUI 首次布局或宽度变化时会清空未测量行的高度估值。
                                if scroll.viewport_bounds().size.width != previous_width {
                                    let scroll = scroll.clone();
                                    window.defer(cx, move |window, _| {
                                        scroll.with_uniform_item_height(px(MOD_ROW_H_BASE));
                                        window.refresh();
                                    });
                                }
                            },
                        )
                        .absolute()
                        .size(px(0.)),
                    ),
            );
        }
        panel
    }
}
