//! 主页顶部主卡（hero）：refined / prism 两套版式、进度、版本胶囊与操作区。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    pub(super) fn hero(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        if p.is_prism() {
            self.hero_prism(p, cx)
        } else {
            self.hero_refined(p, cx)
        }
    }

    pub(super) fn hero_icon(tone: &str) -> &'static str {
        match tone {
            "new" => "download",
            "error" => "alert",
            "ok" => "checkCircle",
            "idle" => "spark",
            _ => "refresh",
        }
    }

    pub(super) fn hero_colors(p: &Palette, tone: &str) -> (gpui_kit::Hsla, gpui_kit::Hsla) {
        match tone {
            "ok" => (p.good, p.good.opacity(0.10)),
            "error" => (p.bad, p.bad.opacity(0.10)),
            "busy" => (p.sky, p.sky.opacity(0.10)),
            _ => (p.accent, p.accent_soft),
        }
    }

    fn target_lang_name(&self) -> String {
        let code = self.cfg.language.trim();
        if code.is_empty() {
            return String::new();
        }
        if let Some(lang) = self.ui_langs.iter().find(|l| l.code == code) {
            if !lang.name.is_empty() {
                return lang.name.clone();
            }
        }
        match code {
            "zh-Hans" => "简体中文".to_string(),
            "zh-Hant" => "繁體中文".to_string(),
            "en" => "English".to_string(),
            _ => self
                .langs
                .iter()
                .find(|l| l.name == code && !l.display_name.is_empty())
                .map(|l| l.display_name.clone())
                .unwrap_or_else(|| code.to_string()),
        }
    }

    fn hero_kicker(&self) -> String {
        let name = self.target_lang_name();
        let base = i18n::t("main.heroKicker");
        if name.is_empty() {
            base
        } else if i18n::current().starts_with("zh") {
            format!("{name}{base}")
        } else {
            format!("{name} {base}")
        }
    }

    fn switch_lang_label(&self, lang_code: &str) -> String {
        let display = self
            .langs
            .iter()
            .find(|l| l.name == lang_code && !l.display_name.is_empty())
            .map(|l| l.display_name.clone())
            .unwrap_or_else(|| self.target_lang_name());
        if display.is_empty() {
            i18n::t("main.langSwitchBtn")
        } else if i18n::current().starts_with("zh") {
            format!("切换到 {display}")
        } else {
            format!("Switch to {display}")
        }
    }

    fn hero_switch_lang_btn(
        &self,
        p: &Palette,
        d: &MainDerived,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::Stateful<Div>> {
        let lang_name = self
            .langs
            .iter()
            .find(|l| !l.empty && !l.current && l.name == self.cfg.language)
            .map(|l| l.name.clone())?;
        let label = self.switch_lang_label(&lang_name);
        Some(
            widgets::button("hero-switch-lang")
                .small()
                .icon("globe")
                .label(label)
                .disabled(d.actions_disabled)
                .render(p)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let n = lang_name.clone();
                    this.run_if_game_closed(
                        "gamerun.actionLanguage",
                        Box::new(move |this, cx| this.switch_language(n.clone(), cx)),
                        cx,
                    );
                })),
        )
    }

    pub(super) fn hero_actions(&self, p: &Palette, d: &MainDerived, cx: &mut Context<Self>) -> Div {
        let mut row = h_flex().gap(px(7.)).mt(px(1.));
        if d.offer_update {
            row = row
                .child(
                    widgets::button("download")
                        .primary()
                        .icon("download")
                        .label(d.download_label.clone())
                        .busy(d.show_progress)
                        .disabled(d.download_disabled)
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.run_update_download(cx))),
                )
                .child(
                    widgets::button("check")
                        .icon("refresh")
                        .label(d.check_label.clone())
                        .busy(self.busy)
                        .disabled(d.actions_disabled)
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.run_update_check(cx))),
                );
        } else {
            row = row.child(
                widgets::button("check")
                    .primary()
                    .icon("refresh")
                    .label(d.check_label.clone())
                    .busy(self.busy)
                    .disabled(d.actions_disabled)
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.run_update_check(cx))),
            );
        }
        row
    }

    pub(super) fn hero_progress(&self, p: &Palette, d: &MainDerived) -> Div {
        let live = if self.state.phase == "installing" {
            i18n::t("main.installing")
        } else {
            i18n::t("main.downloading")
        };
        // 有字节进度就显示「12.3 MB / 45.6 MB · 27%」；总长未知时显示不定态进度条。
        let pr = trovepal_core::client::DownloadProgress {
            done: d.downloaded_bytes,
            total: (d.total_bytes > 0).then_some(d.total_bytes),
        };
        let (size_label, bar_pct) = if pr.total.is_some_and(|t| t > 0) {
            (format!("{} · {}%", pr.label(), d.pct), d.pct as f64)
        } else if pr.done > 0 {
            (pr.label(), -1.0)
        } else {
            (format!("{}%", d.pct), d.pct as f64)
        };
        v_flex()
            .w_full()
            .mt(px(11.))
            .gap(px(5.))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .child(div().text_size(px(11.5)).text_color(p.ink3).child(live))
                    .child(
                        div()
                            .font_family(widgets::MONO_FONT)
                            .text_size(px(12.))
                            .font_weight(widgets::W650)
                            .text_color(p.accent_text)
                            .child(size_label),
                    ),
            )
            .child(widgets::progress(p, bar_pct))
    }

    pub(super) fn version_pills(&self, p: &Palette, d: &MainDerived) -> Div {
        let pill = |caption: String, ver: String, is_new: bool| -> Div {
            let fg = if is_new { p.accent_text } else { p.ink2 };
            let mut e = h_flex()
                .items_center()
                .gap(px(6.))
                .h(px(24.))
                .px_2()
                .rounded(px(5.))
                .border_1()
                .border_color(p.line)
                .bg(p.input)
                .flex_none();
            if is_new {
                e = e
                    .border_color(p.accent.opacity(0.38))
                    .bg(p.accent_soft);
            }
            e.child(div().text_size(px(11.)).text_color(p.ink3).child(caption)).child(
                div()
                    .font_family(widgets::MONO_FONT)
                    .text_size(px(12.5))
                    .font_weight(widgets::W650)
                    .text_color(fg)
                    .child(ver_label(ver)),
            )
        };
        h_flex()
            .items_center()
            .gap(px(9.))
            .child(pill(
                i18n::t("main.currentVer"),
                self.state.current_version.clone(),
                false,
            ))
            .child(
                widgets::icon("arrowRight", true, 14.).text_color(if d.newer_pill {
                    p.accent_text
                } else {
                    p.ink3
                }),
            )
            .child(pill(
                i18n::t("main.latestVer"),
                self.state.latest_version.clone(),
                d.newer_pill,
            ))
    }

    /// refined 状态主卡：左缘 2px 色条 + 图标块 + 标题/版本 + 操作 + 底部提示。
    pub(super) fn hero_refined(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let d = self.main_derived(&self.state);
        let bar = match d.hero_tone {
            "ok" => p.good,
            "error" => p.bad,
            "busy" => p.sky,
            _ => p.accent,
        };
        let mut card = v_flex()
            .w_full()
            .pt(px(14.))
            .px(px(17.))
            .pb(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(p.line2)
            .bg(p.panel)
            .overflow_hidden()
            .relative()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .bg(bar.opacity(0.85)),
            );
        if d.is_idle {
            card = card.child(
                v_flex()
                    .items_center()
                    .gap(px(3.))
                    .py(px(14.))
                    .px(px(10.))
                    .pt(px(6.))
                    .child(
                        div()
                            .size(px(46.))
                            .rounded(px(14.))
                            .bg(p.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .mb(px(8.))
                            .child(widgets::icon("refresh", true, 23.).text_color(p.accent)),
                    )
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(i18n::t("main.idleTitle")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink3)
                            .child(i18n::t("main.idleHint")),
                    )
                    .child(div().mt(px(12.)).child(
                        widgets::button("check-idle")
                            .primary()
                            .icon("refresh")
                            .label(d.check_label.clone())
                            .busy(self.busy)
                            .disabled(d.actions_disabled)
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_update_check(cx))),
                    )),
            );
        } else {
            let (fg, soft) = Self::hero_colors(&p, d.hero_tone);
            card = card.child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(12.))
                    .child(
                        div()
                            .size(px(32.))
                            .rounded(px(7.))
                            .bg(soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .mt(px(1.))
                            .flex_none()
                            .child(if d.hero_tone == "busy" {
                                widgets::spinner(p, 17., fg).into_any_element()
                            } else {
                                widgets::icon(Self::hero_icon(d.hero_tone), true, 17.)
                                    .text_color(fg)
                                    .into_any_element()
                            }),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(6.))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(widgets::icon("spark", true, 12.).text_color(p.accent))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(p.ink3)
                                            .child(self.hero_kicker()),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(7.))
                                    .child(
                                        div()
                                            .size(px(5.))
                                            .rounded_full()
                                            .bg(self.phase_dot(&self.state))
                                            .flex_none(),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(16.5))
                                            .font_weight(widgets::W650)
                                            .min_w_0()
                                            .when(d.is_latest, |el| el.text_color(p.good_text))
                                            .child(d.hero_title.clone()),
                                    ),
                            )
                            .when(
                                !d.is_latest
                                    && self.state.current_version != self.state.latest_version,
                                |el| el.child(self.version_pills(&p, &d)),
                            ),
                    )
                    .child(self.hero_actions(&p, &d, cx)),
            );
        }
        if d.show_progress {
            card = card.child(self.hero_progress(&p, &d));
        }
        let switch_btn = self.hero_switch_lang_btn(&p, &d, cx);
        card.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .mt(px(12.))
                .pt(px(10.))
                .border_t_1()
                .border_color(p.line)
                .text_color(p.ink3)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(6.))
                        .child(widgets::icon("infoCircle", true, 12.).text_color(p.ink3))
                        .child(div().text_size(px(11.5)).child(d.hero_tip.clone())),
                )
                .when_some(switch_btn, |el, btn| el.child(btn)),
        )
    }

    /// prism 状态主卡：左文右饰（62px 图标块 + 贴纸 + 7 积木；mygo heroPrism）。
    pub(super) fn hero_prism(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let d = self.main_derived(&self.state);
        let (tint, ink) = match d.hero_tone {
            "new" => (p.tint_sun, p.ink_sun),
            "ok" => (p.tint_mint, p.ink_mint),
            "error" => (p.tint_coral, p.ink_coral),
            _ => (p.tint_purple, p.ink_purple),
        };
        // 积木数：进度=按 pct 填充；idle=2；new=5；ok=7；error=3；默认 4
        let bricks = if d.show_progress {
            (((d.pct as f64) / 100. * 7. + 0.5) as i32).clamp(1, 7)
        } else if d.is_idle {
            2
        } else {
            match d.hero_tone {
                "new" => 5,
                "ok" => 7,
                "error" => 3,
                _ => 4,
            }
        };

        let mut left = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(9.))
            .pt(px(16.))
            .px(px(18.))
            .pb(px(14.));
        if d.is_idle {
            left = left
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(widgets::W900)
                        .text_color(p.ink)
                        .child(i18n::t("main.idleTitle")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink2)
                        .child(i18n::t("main.idleHint")),
                );
        } else {
            let (body, suffix) = hero_title_parts(&d.hero_title);
            let mut title_row = h_flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .bg(self.phase_dot(&self.state))
                        .flex_none(),
                )
                .child(
                    div()
                        .text_size(px(21.))
                        .font_weight(widgets::W900)
                        .min_w_0()
                        .when(d.is_latest, |el| el.text_color(p.ink_mint))
                        .child(body),
                );
            if !suffix.is_empty() {
                title_row = title_row.child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(widgets::W600)
                        .text_color(p.ink3)
                        .child(suffix),
                );
            }
            left = left
                .child(h_flex().child(
                    div()
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .border_2()
                        .border_color(p.line2)
                        .bg(tint)
                        .text_color(ink)
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(widgets::W800)
                                .child(self.hero_kicker()),
                        ),
                ))
                .child(title_row);
            if !d.is_latest && self.state.current_version != self.state.latest_version {
                let arrow = if d.newer_pill { p.ink_sun } else { p.ink3 };
                left = left.child(
                    h_flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink3)
                                .child(i18n::t("main.currentVer")),
                        )
                        .child(
                            div()
                                .font_family(widgets::MONO_FONT)
                                .text_size(px(24.))
                                .font_weight(widgets::W800)
                                .text_color(p.ink)
                                .child(ver_label(self.state.current_version.clone())),
                        )
                        .child(widgets::icon("arrowRight", false, 18.).text_color(arrow))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink3)
                                .child(i18n::t("main.latestVer")),
                        )
                        .child(
                            div()
                                .font_family(widgets::MONO_FONT)
                                .text_size(px(24.))
                                .font_weight(widgets::W800)
                                .when(d.newer_pill, |el| el.text_color(p.ink_sun))
                                .child(ver_label(self.state.latest_version.clone())),
                        ),
                );
            }
        }
        left = left.child(self.hero_actions(&p, &d, cx));
        if d.show_progress {
            left = left.child(self.hero_progress(&p, &d));
        }
        let switch_btn = self.hero_switch_lang_btn(&p, &d, cx);
        left = left.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .text_color(p.ink2)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(6.))
                        .child(widgets::icon("infoCircle", false, 12.).text_color(p.ink2))
                        .child(div().text_size(px(11.5)).child(d.hero_tip.clone())),
                )
                .when_some(switch_btn, |el, btn| el.child(btn)),
        );

        // 装饰栏：62px 图标块 + 贴纸徽章 + 7 积木
        let decor_badge_bg = match d.badge_tone {
            Tone::Brand | Tone::Amber => p.sun,
            Tone::Ruby => p.coral,
            Tone::Jade => p.mint,
            Tone::None => p.panel,
            _ => p.purple,
        };
        let decor = v_flex()
            .w(px(196.))
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(14.))
            .px(px(16.))
            .border_l_2()
            .border_dashed()
            .border_color(p.line_soft)
            .child(
                div()
                    .size(px(62.))
                    .rounded(px(16.))
                    .bg(tint)
                    .border_2()
                    .border_color(p.line2)
                    .shadow(widgets::hard_shadow(p, 4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if d.hero_tone == "busy" {
                        widgets::spinner(p, 26., ink).into_any_element()
                    } else {
                        widgets::icon(Self::hero_icon(d.hero_tone), false, 26.)
                            .text_color(ink)
                            .into_any_element()
                    }),
            )
            .child(widgets::sticker_badge(p, d.badge_text.clone(), decor_badge_bg))
            .child(
                h_flex().gap(px(4.)).children((0..7).map(|i| {
                    let mut b = div()
                        .size(px(22.))
                        .h(px(9.))
                        .rounded(px(3.))
                        .border_2()
                        .border_color(p.line2);
                    b = if i < bricks {
                        b.bg(p.sun)
                    } else {
                        b.bg(p.line_soft)
                    };
                    b
                })),
            );

        h_flex()
            .w_full()
            .items_stretch()
            .rounded(px(22.))
            .border_2()
            .border_color(p.line2)
            .bg(p.panel)
            .overflow_hidden()
            .shadow(widgets::hard_shadow(p, 4.))
            .child(left)
            .child(decor)
    }
}
