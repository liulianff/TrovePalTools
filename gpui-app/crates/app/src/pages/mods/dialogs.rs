//! 模组页的浮层：删除确认、冲突明细、浮层头图标。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 删除确认浮层（mygo deleteConfirmModal）。
    pub(super) fn overlay_mod_delete(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(file) = self.mod_delete_ask.as_ref() else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let panel = crate::overlay::panel(&theme, 440.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(self.overlay_head_icon(p, "trash", crate::overlay::Tone::Danger))
                    .child(
                        crate::overlay::title(&theme, i18n::t("mods.deleteTitle")),
                    ),
            )
            .child(crate::overlay::line(
                &theme,
                i18n::tf("mods.deleteText", std::slice::from_ref(file)),
            ))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(5.))
                    .mt(px(6.))
                    .text_color(p.bad_text)
                    .child(widgets::icon("alert", !p.is_prism(), 12.).text_color(p.bad_text))
                    .child(
                        div().text_size(px(12.)).child(i18n::t("mods.deleteWarn")),
                    ),
            )
            .child(
                crate::overlay::footer()
                    .child(
                        widgets::button("md-cancel")
                            .label(i18n::t("common.cancel"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mod_delete_ask = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        widgets::button("md-ok")
                            .danger()
                            .label(i18n::t("common.delete"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_delete_mod(cx)
                            })),
                    ),
            );
        crate::overlay::mount_closable("mod-del", &theme, panel, cx, |this, cx| {
            this.mod_delete_ask = None;
            cx.notify();
        })
    }

    /// 启用冲突确认浮层（mygo enableConflictModal）。
    pub(super) fn overlay_mod_conflict(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some((file, conflicts)) = self.mod_conflict_ask.as_ref() else {
            return div().into_any_element();
        };
        let panel = crate::overlay::panel(&theme, 460.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(self.overlay_head_icon(p, "warn", crate::overlay::Tone::Danger))
                    .child(crate::overlay::title(
                        &theme,
                        i18n::t("mods.enableConflictTitle"),
                    )),
            )
            .child(crate::overlay::line(
                &theme,
                i18n::tf("mods.enableConflictText", std::slice::from_ref(file)),
            ))
            .child(
                v_flex()
                    .w_full()
                    .max_h(px(140.))
                    .mt(px(8.))
                    .py(px(4.))
                    .px(px(10.))
                    .rounded(px(5.))
                    .bg(p.input)
                    .border_1()
                    .border_color(p.line)
                    .overflow_y_scrollbar()
                    .pr(px(14.))
                    .id("conflict-names")
                    .children(conflicts.iter().map(|c| {
                        div()
                            .text_size(px(12.5))
                            .text_color(p.ink2)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(c.clone())
                            .into_any_element()
                    })),
            )
            .child(
                crate::overlay::footer()
                    .child(
                        widgets::button("mc-cancel")
                            .label(i18n::t("common.cancel"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.mod_conflict_ask = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        widgets::button("mc-ok")
                            .primary()
                            .label(i18n::t("mods.enableConflictConfirm"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.confirm_conflict_enable(cx)
                            })),
                    ),
            );
        crate::overlay::mount_closable("mod-enable", &theme, panel, cx, |this, cx| {
            this.mod_conflict_ask = None;
            cx.notify();
        })
    }

    /// 弹窗头图标块（overlay::head 的移植图标版）。
    pub(crate) fn overlay_head_icon(
        &self,
        p: &Palette,
        ico: &'static str,
        tone: crate::overlay::Tone,
    ) -> gpui_kit::Div {
        let (bg, fg) = tone.block_colors(p);
        let prism = p.is_prism();
        let mut block = gpui_kit::div()
            .size(px(if prism { 40. } else { 38. }))
            .flex()
            .items_center()
            .justify_center()
            .bg(bg)
            .flex_none();
        if prism {
            block = block.rounded(px(12.)).border_2().border_color(p.line2);
        } else {
            block = block.rounded(px(9.)).border_1().border_color(p.line);
        }
        block.child(widgets::icon(ico, !prism, 21.).text_color(fg))
    }
}
