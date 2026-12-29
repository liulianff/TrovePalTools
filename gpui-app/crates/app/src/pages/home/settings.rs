//! 主页「游戏设置」卡：目标信息 + 显示语言/字体两列的通用行组件。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 游戏设置面板：目录行 + 语言/字体两列（mygo gameSettings）。
    pub(super) fn game_settings(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let prism = p.is_prism();
        let st = &self.state;
        let dir_label = if st.target.is_empty() {
            i18n::t("main.dirRow")
        } else {
            i18n::tf(
                "main.dirRowWithTarget",
                &[gamedir::target_label_id(&st.target)],
            )
        };
        let via_label = i18n::lookup(&format!("via.{}", st.via)).unwrap_or_default();
        let mut dir_value = st.game_dir.clone();
        if dir_value.is_empty() && !st.via.is_empty() {
            dir_value = via_label.clone();
        }
        if dir_value.is_empty() {
            dir_value = i18n::t("common.notProbed");
        }
        let dir_title = if !st.game_dir.is_empty() && !st.via.is_empty() {
            format!(
                "{} ({})",
                st.game_dir,
                i18n::tf("main.dirSource", std::slice::from_ref(&via_label))
            )
        } else {
            st.game_dir.clone()
        };

        let mut head = v_flex().gap(px(2.)).pt(px(12.)).px(px(16.)).pb(px(9.));
        if prism {
            head = head
                .pt(px(14.))
                .px(px(16.))
                .pb(px(10.))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .size(px(28.))
                                .rounded(px(9.))
                                .border_2()
                                .border_color(p.line2)
                                .bg(p.tint_mint)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(widgets::icon("gear", false, 15.).text_color(p.ink_mint)),
                        )
                        .child(
                            v_flex()
                                .child(
                                    div()
                                        .text_size(px(14.5))
                                        .font_weight(widgets::W800)
                                        .child(i18n::t("main.quickTitle")),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.ink2)
                                        .child(i18n::t("main.quickDesc")),
                                ),
                        ),
                );
        } else {
            head = head
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(widgets::W650)
                        .child(i18n::t("main.quickTitle")),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.ink3)
                        .child(i18n::t("main.quickDesc")),
                );
        }

        // 目录行
        let mut dir_row = h_flex()
            .id("dir-row")
            .w_full()
            .items_center()
            .gap(px(11.))
            .min_h(px(46.))
            .py_2()
            .px(px(17.))
            .border_t_1()
            .border_color(p.line);
        if prism {
            dir_row = dir_row
                .mx(px(12.))
                .rounded(px(12.))
                .border_2()
                .border_color(p.line2)
                .px(px(12.));
        }
        let dir_link_el: AnyElement = if st.game_dir.is_empty() {
            div()
                .font_family(widgets::MONO_FONT)
                .text_size(px(11.5))
                .text_color(p.ink2)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(dir_value)
                .into_any_element()
        } else {
            let dir = st.game_dir.clone();
            div()
                .id("dir-link")
                .cursor_pointer()
                .min_w_0()
                .font_family(widgets::MONO_FONT)
                .text_size(px(11.5))
                .text_color(p.ink2)
                .hover(move |s| s.text_color(p.accent_text).underline())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_path(dir.clone(), cx)
                }))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(dir_value)
                .into_any_element()
        };
        let dir_row = crate::widgets::with_tip(
            dir_row.child(self.icon_tile(p, "folder", 28., true)).child(
                v_flex()
                    .flex_none()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(widgets::W600)
                            .whitespace_nowrap()
                            .child(dir_label),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .whitespace_nowrap()
                            .child(i18n::t("main.dirTip")),
                    ),
            ),
            dir_title,
        )
        .child(
            // 路径右对齐并占满剩余宽度：外层 flex_1 才能让内层 ellipsis 真正收缩
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .justify_end()
                .child(dir_link_el),
        );

        // 两列
        let cols = crate::shared_ui::game_settings_columns()
            .child(self.lang_column(p, cx))
            .child(self.font_column(p, cx));
        let cols = if prism {
            // mygo：prism 两列 padding(10,12,12,12)
            cols.pt(px(10.)).px(px(12.)).pb(px(12.))
        } else {
            cols
        };
        let mut panel = v_flex()
            .w_full()
            .rounded(px(if prism { 20. } else { 8. }))
            .overflow_hidden();
        if prism {
            panel = panel
                .border_2()
                .border_color(p.line2)
                .bg(p.panel)
                .shadow(widgets::hard_shadow(p, 4.));
        } else {
            panel = panel.border_1().border_color(p.line).bg(p.panel);
        }
        panel.child(head).child(dir_row).child(cols)
    }

    /// 单选列容器（mygo optColumn：面板底细边框 + 头行 + 146px 内滚）。
    pub(super) fn opt_column(
        &self,
        p: &Palette,
        key: &'static str,
        head: Div,
        list: impl IntoIterator<Item = AnyElement>,
    ) -> gpui_kit::Stateful<Div> {
        let prism = p.is_prism();
        let mut col = v_flex()
            .id(key)
            .flex_1()
            .min_w_0()
            .rounded(px(if prism { 14. } else { 8. }))
            .overflow_hidden();
        if prism {
            col = col.border_2().border_color(p.line2).bg(p.panel);
        } else {
            col = col.border_1().border_color(p.line).bg(p.panel2);
        }
        col.child(head).child(
            v_flex()
                .id(SharedString::from(format!("{key}-scroll")))
                .w_full()
                // 上限按"整 4 行"给：prism 行有 2px 描边（每行 ~34），146 会把第 4 行切一半
                .max_h(px(if prism { 164. } else { 146. }))
                .overflow_y_scrollbar()
                // 右侧留出滚动条条带(行内删除钮不被压)
                .pr(px(14.))
                .border_t_1()
                .border_dashed()
                .border_color(if prism { p.line_soft } else { p.line2 })
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(2.))
                        .pt(px(4.))
                        // 右侧留出滚动条带(与页面级 14px 约定一致),行尾删除钮不再被 thumb 压住
                        .pl(px(6.))
                        .pr(px(16.))
                        .pb(px(6.))
                        .children(list),
                ),
        )
    }

    /// 列头行（mygo optHead：图标方块 + 标题 + 右侧值；字体列另挂导入按钮）。
    pub(super) fn opt_head(&self, p: &Palette, ico: &'static str, title: String, value: String, mono: bool) -> Div {
        let prism = p.is_prism();
        let mut v = div()
            .text_size(px(12.5))
            .text_color(if prism { p.ink } else { p.ink2 })
            .min_w_0()
            .whitespace_nowrap()
            .overflow_hidden()
            .child(value);
        if mono {
            v = v.font_family(widgets::MONO_FONT);
        }
        if prism {
            v = v.font_weight(widgets::W800);
        }
        h_flex()
            .w_full()
            .items_center()
            .gap(px(11.))
            .min_h(px(40.))
            .py(px(6.))
            .px(px(10.))
            .child(self.icon_tile(p, ico, 28., true))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(widgets::W600)
                    .flex_none()
                    .whitespace_nowrap()
                    .child(title),
            )
            .child(div().flex_1())
            .child(v)
    }

    /// 单选列表行（mygo optRow）。`trailing` 是行尾附加元素（删除钮等）。
    #[allow(clippy::too_many_arguments)]
    pub(super) fn opt_row(
        &self,
        p: &Palette,
        key: &str,
        current: bool,
        enabled: bool,
        tip: String,
        body: Div,
        trailing: Option<AnyElement>,
        on_pick: impl Fn(&mut AppShell, &mut Context<AppShell>) + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let prism = p.is_prism();
        let mut b = div()
            .id(SharedString::from(format!("{key}-pick")))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(32.))
            .py(px(4.))
            .pl(px(10.))
            .pr(px(20.))
            .rounded(px(if prism && current { 9. } else { 5. }))
            .text_color(if current { p.ink } else { p.ink2 });
        if current {
            if prism {
                // web prism .opt-row.is-current：tint-mint 底 + line 边 + 1.5px 硬投影
                b = b
                    .bg(p.tint_mint)
                    .border_2()
                    .border_color(p.line)
                    .shadow(widgets::hard_shadow(p, 1.5));
            } else {
                b = b
                    .bg(p.accent_soft)
                    .border_1()
                    .border_color(p.accent.opacity(0.38));
            }
        } else {
            b = b.border_1().border_color(gpui_kit::transparent_black());
            if enabled {
                // web prism opt hover = tint-purple；refined = hover 底
                let hover_bg = if prism { p.tint_purple } else { p.hover };
                b = b.hover(move |s| s.bg(hover_bg).text_color(p.ink));
            }
        }
        if enabled {
            b = b
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| on_pick(this, cx)));
        } else {
            b = b.cursor_default();
        }
        let b = crate::widgets::with_tip(b, tip).child(body.gap(px(8.)).flex_1());
        let mut row = h_flex().w_full().items_center().gap(px(4.)).child(b);
        if let Some(t) = trailing {
            row = row.child(t);
        }
        row
    }

    /// 勾标（mygo optRadio：16 宽，当前项画 check）。
    pub(super) fn opt_radio(&self, p: &Palette, on: bool) -> Div {
        div()
            .w(px(16.))
            .flex()
            .justify_center()
            .flex_none()
            .child(if on {
                widgets::icon("check", !p.is_prism(), 13.)
                    .text_color(p.accent)
                    .into_any_element()
            } else {
                div().into_any_element()
            })
    }

    /// 状态小字（使用中 / 下载 / 启用）。
    pub(super) fn opt_state(&self, p: &Palette, text: String) -> Div {
        div()
            .text_size(px(10.5))
            .font_weight(widgets::W600)
            .text_color(if p.is_prism() { p.ink_mint } else { p.accent_text })
            .whitespace_nowrap()
            .flex_none()
            .child(text)
    }

    pub(super) fn opt_empty(&self, p: &Palette, text: String) -> Div {
        div()
            .text_size(px(11.))
            .text_color(p.ink3)
            .py(px(10.))
            .px(px(8.))
            .child(text)
    }

    /// 行尾删除钮（mygo optDelete：22×22 ×，悬停变红）。
    pub(super) fn opt_delete(
        &self,
        p: &Palette,
        key: &str,
        tip: String,
        on_delete: impl Fn(&mut AppShell, &mut Context<AppShell>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let el = div()
            .id(SharedString::from(format!("{key}-del")))
            .flex()
            .items_center()
            .justify_center()
            .size(px(22.))
            .rounded(px(4.))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .text_color(p.ink3)
            .flex_none()
            .when(!self.busy, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.border_color(p.bad).text_color(p.bad))
                    .on_click(cx.listener(move |this, _, _, cx| on_delete(this, cx)))
            })
            .when(self.busy, |el| el.cursor_default())
            .child(div().text_size(px(14.)).child("×"));
        crate::widgets::with_tip(el, tip).into_any_element()
    }
}
