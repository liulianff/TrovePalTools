//! 应用外壳静态框架：标题栏、侧边栏、状态栏、内容区路由与提示条。

use super::*;

impl AppShell {
    // ---------- 渲染 ----------

    /// 自绘标题栏：品牌 + 页面名 + 主题钮 + 最小化/最大化/关闭。
    /// 对齐 mygo `titlebar()`/`capButton()`：refined 38px 细线；prism 40px 无边框 +
    /// 底部 3px 彩虹条。GPUI 在 `appears_transparent: true` 时不再画系统标题栏，
    /// 拖动走 HTCAPTION 原生通道(`WindowControlArea::Drag`)，三键中 Min/Max
    /// 也走原生命中(HTMINBUTTON/HTMAXBUTTON)，✕ 与主题钮保持纯 client 点击。
    pub(super) fn titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let prism = p.is_prism();
        let page_name = match self.page {
            Page::ModTools => i18n::t("modtools.title"),
            Page::Tools => i18n::t("tools.title"),
            Page::LangParser => i18n::t("langparser.title"),
            Page::Swf => i18n::t("swf.title"),
            Page::Main => i18n::t("nav.main"),
            Page::Launch => i18n::t("nav.launch"),
            Page::Mods => i18n::t("nav.mods"),
            Page::Catalog => i18n::t("nav.catalog"),
            Page::Settings => i18n::t("nav.settings"),
            Page::Feedback => i18n::t("nav.feedback"),
            Page::About => i18n::t("nav.about"),
        };
        let dark = self.cfg.theme != "light";

        crate::shared_ui::titlebar_frame(&p)
            .w_full()
            .window_control_area(gpui_kit::WindowControlArea::Drag)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(crate::shared_ui::titlebar_brand(&p, page_name))
                    .when(!self.cfg.active_target.is_empty(), |el| {
                        let label = trovepal_core::gamedir::target_label_id(&self.cfg.active_target);
                        let can_select = self.targets.len() >= 2;
                        let open = self.target_menu_open;
                        let mut pill = h_flex()
                            .id("title-target-switch")
                            .items_center()
                            .gap(px(5.))
                            .h(px(24.))
                            .px(px(8.))
                            .rounded(p.radius_sm())
                            .border_1()
                            .border_color(if open { p.accent } else { p.line2 })
                            .bg(if open { p.accent_soft } else { p.panel })
                            .occlude()
                            .child(
                                crate::widgets::icon("target", true, 12.)
                                    .text_color(p.accent_text),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(if open { p.ink } else { p.ink2 })
                                    .whitespace_nowrap()
                                    .child(label),
                            )
                            .when(can_select, |el| {
                                el.child(
                                    crate::widgets::icon("chevDown", true, 12.)
                                        .text_color(if open { p.accent_text } else { p.ink3 }),
                                )
                            });
                        if can_select {
                            pill = pill
                                .cursor_pointer()
                                .hover(move |s| s.border_color(p.accent).text_color(p.ink))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.target_menu_open = !this.target_menu_open;
                                    cx.notify();
                                }));
                            el.child(crate::widgets::with_tip(pill, i18n::t("titlebar.selectTarget")))
                        } else {
                            el.child(pill)
                        }
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(gpui_kit::WindowControlArea::Drag),
            )
        .child(
            h_flex()
                .items_center()
                .gap(px(1.))
                .child({
                    let cur_code = self.cfg.ui_lang.as_str();
                    let next_label = if self.ui_langs.len() >= 2 {
                        let next_ix = self
                            .ui_langs
                            .iter()
                            .position(|l| l.code == cur_code)
                            .map(|i| (i + 1) % self.ui_langs.len())
                            .unwrap_or(0);
                        self.ui_langs[next_ix].name.clone()
                    } else if cur_code.starts_with("zh") {
                        "English".to_string()
                    } else {
                        "简体中文".to_string()
                    };
                    let tip = if cur_code.starts_with("zh") {
                        format!("切换语言 → {next_label}")
                    } else {
                        format!("Switch language → {next_label}")
                    };
                    let mut el = div()
                        .id("cap-lang")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(if prism { 30. } else { 26. }))
                        .rounded(px(if prism { 8. } else { 5. }))
                        .cursor_pointer()
                        .occlude();
                    if prism {
                        el = el
                            .h(px(28.))
                            .border_2()
                            .border_color(p.line2)
                            .bg(p.panel)
                            .shadow(crate::widgets::hard_shadow(&p, 2.))
                            .text_color(p.ink2);
                    } else {
                        el = el.text_color(p.ink3).hover(move |s| {
                            s.bg(p.hover).text_color(p.ink)
                        });
                    }
                    let el = crate::widgets::with_tip(el, tip);
                    el.child(
                        crate::widgets::icon("globe", !prism, 14.).text_color(if prism {
                            p.ink2
                        } else {
                            p.ink3
                        }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.cycle_ui_lang(window, cx)))
                })
                .child({
                    // 主题钮（prism：30×28 描边硬阴影，图标随明暗换色）
                    // web Shell.tsx：暗色显示月亮（点击去亮色），亮色显示太阳
                    let (theme_ico, theme_tip) = if dark {
                        (
                            "moon",
                            format!("{} · Ctrl+T", i18n::t("titlebar.toLight")),
                        )
                    } else {
                        (
                            "sun",
                            format!("{} · Ctrl+T", i18n::t("titlebar.toDark")),
                        )
                    };
                    let mut el = div()
                        .id("cap-theme")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(if prism { 30. } else { 26. }))
                        .rounded(px(if prism { 8. } else { 5. }))
                        .cursor_pointer()
                        .occlude();
                    if prism {
                        el = el
                            .h(px(28.))
                            .border_2()
                            .border_color(p.line2)
                            .bg(p.panel)
                            .shadow(crate::widgets::hard_shadow(&p, 2.))
                            .text_color(if dark { p.moon_icon } else { p.sun_ico });
                    } else {
                        el = el.text_color(p.ink3).hover(move |s| {
                            s.bg(p.hover).text_color(p.ink)
                        });
                    }
                    let el = crate::widgets::with_tip(el, theme_tip);
                    el.child(
                        crate::widgets::icon(theme_ico, !prism, 14.).text_color(if prism {
                            if dark { p.moon_icon } else { p.sun_ico }
                        } else {
                            p.ink3
                        }),
                    )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx)))
                })
                .child(if prism {
                    div().w(px(2.)).h(px(16.)).bg(p.line_soft).mx(px(6.))
                } else {
                    div().w(px(1.)).h(px(13.)).bg(p.line2).mx(px(5.))
                })
                .child(self.cap_button(&p, "cap-min", "minimize", i18n::t("titlebar.minimize"), false)
                    // HTMINBUTTON:系统原生命中通道(hover 系统高亮)
                    .window_control_area(gpui_kit::WindowControlArea::Min)
                    .on_click(|_, window, _| window.minimize_window()))
                .child(self.cap_button(
                    &p,
                    "cap-max",
                    if self.maximized { "restore" } else { "maximize" },
                    if self.maximized {
                        i18n::t("titlebar.restore")
                    } else {
                        i18n::t("titlebar.maximize")
                    },
                    false,
                )
                // HTMAXBUTTON:悬停出 Win11 Snap Layouts 面板(对齐 mygo MaximizeButton)
                .window_control_area(gpui_kit::WindowControlArea::Max)
                .on_click(|_, window, _| window.zoom_window()))
                .child(self.cap_button(&p, "cap-close", "close", i18n::t("titlebar.toTray"), true)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_quit(cx)))),
        )
    }

    /// 标题栏三键（mygo capButton；refined 30×26 / prism 40×28；关闭悬停变红）。
    fn cap_button(
        &self,
        p: &crate::theme::Palette,
        id: &'static str,
        ico: &'static str,
        tip: String,
        danger: bool,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let prism = p.is_prism();
        let (w, h) = if prism { (40., 28.) } else { (30., 26.) };
        let mut el = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .rounded(px(5.))
            .cursor_pointer()
            .text_color(p.ink3)
            .occlude();
        if danger {
            // 关闭：refined 红底白字；prism 珊瑚底深字
            el = el.hover(move |s| {
                if prism {
                    s.bg(p.coral).text_color(p.ink)
                } else {
                    s.bg(p.bad).text_color(p.on_bad())
                }
            });
        } else {
            el = el.hover(move |s| s.bg(p.hover).text_color(p.ink));
        }
        let el = crate::widgets::with_tip(el, tip);
        el.child(crate::widgets::icon(ico, !prism, 14.).text_color(p.ink3))
    }

    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let mods_sub = if self.mods.is_empty() {
            i18n::t("nav.modsTagline")
        } else {
            i18n::tf("nav.modsCount", &[self.mods.len().to_string()])
        };
        let main_sub = if self.state.current_version.is_empty() {
            i18n::t("main.badge.idle")
        } else {
            i18n::tf("nav.currentVer", std::slice::from_ref(&self.state.current_version))
        };

        crate::shared_ui::sidebar(&p, self.sidebar_account_bar(&p, cx))
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(crate::shared_ui::nav_group_label(&p, i18n::t("nav.groupHome")))
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 0, "nav-main", "refresh",
                            i18n::t("nav.main"), main_sub, "Ctrl+1",
                            self.page == Page::Main, 0,
                            self.state.phase == "deferred"
                                && !self.state.latest_version.is_empty(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Main, cx))),
                    )
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 4, "nav-launch", "spark",
                            i18n::t("nav.launch"), i18n::t("nav.launchTagline"), "",
                            self.page == Page::Launch, 0,
                            false,
                        )
                        .when(self.game_update_active() || self.captcha_active(), |el| {
                            el.child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(4.))
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(p.good.opacity(0.32))
                                    .bg(p.good.opacity(0.10))
                                    .text_size(px(10.))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.good_text)
                                    .child(div().size(px(4.)).rounded_full().bg(p.good))
                                    .child(i18n::t("nav.launchActive")),
                            )
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Launch, cx))),
                    )
                    .child(crate::shared_ui::nav_group_label(&p, i18n::t("nav.groupMods")))
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 1, "nav-mods", "mods",
                            i18n::t("nav.mods"), mods_sub, "Ctrl+2",
                            self.page == Page::Mods, self.mods.len(), false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Mods, cx))),
                    )
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 2, "nav-catalog", "download",
                            i18n::t("nav.catalog"), i18n::t("nav.catalogTagline"), "Ctrl+5",
                            self.page == Page::Catalog, 0, false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Catalog, cx))),
                    )
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 7, "nav-modtools", "box",
                            i18n::t("nav.modTools"), i18n::t("nav.modToolsTagline"), "",
                            self.page == Page::ModTools, 0, false,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            let _ = this.ensure_mod_tools(window, cx);
                            this.switch_page(Page::ModTools, cx);
                        })),
                    )
                    .child(crate::shared_ui::nav_group_label(&p, i18n::t("nav.groupTools")))
                    .child({
                        let beta_badge = || {
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.accent.opacity(0.32))
                                .bg(p.accent_soft)
                                .text_size(px(10.))
                                .font_weight(crate::widgets::W600)
                                .text_color(p.accent_text)
                                .child(i18n::t("swf.beta"))
                        };
                        v_flex()
                            .w_full()
                            .gap(px(2.))
                            .child(
                                crate::shared_ui::nav_entry(
                                    &p, 6, "nav-tools", "box",
                                    i18n::t("nav.tools"), i18n::t("nav.toolsTagline"), "",
                                    self.page == Page::Tools, 0, false,
                                )
                                .child(beta_badge())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let _ = this.ensure_tools(window, cx);
                                    this.switch_page(Page::Tools, cx);
                                })),
                            )
                            .child(
                                crate::shared_ui::nav_entry(
                                    &p, 8, "nav-langparser", "infoCircle",
                                    i18n::t("nav.langParser"), i18n::t("nav.langParserTagline"), "",
                                    self.page == Page::LangParser, 0, false,
                                )
                                .child(beta_badge())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let _ = this.ensure_lang_parser(window, cx);
                                    this.switch_page(Page::LangParser, cx);
                                })),
                            )
                            .when(cfg!(feature = "swf"), |el| {
                                el.child(
                                    crate::shared_ui::nav_entry(
                                        &p, 5, "nav-swf", "folder",
                                        i18n::t("swf.title"), i18n::t("swf.subtitle"), "",
                                        self.page == Page::Swf, 0, false,
                                    )
                                    .child(beta_badge())
                                    .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Swf, cx))),
                                )
                            })
                    }),
            )
            .child(div().flex_1())
            .child({
                // 底部：设置 / 问题反馈 / 关于（退出已交给标题栏关闭与托盘，主题切换在标题栏）
                crate::shared_ui::sidebar_footer(&p)
                    .child(
                        crate::shared_ui::foot_entry(
                            &p,
                            "nav-settings",
                            "gear",
                            i18n::t("nav.settings"),
                            "Ctrl+3",
                            self.page == Page::Settings,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Settings, cx))),
                    )
                    .child(
                        crate::shared_ui::foot_entry(
                            &p,
                            "foot-feedback",
                            "infoCircle",
                            i18n::t("nav.feedback"),
                            "",
                            self.page == Page::Feedback,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Feedback, cx))),
                    )
                    .child(
                        crate::shared_ui::foot_entry(
                            &p,
                            "foot-about",
                            "info",
                            i18n::t("nav.about"),
                            "",
                            self.page == Page::About,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::About, cx))),
                    )
            })
    }

    pub(super) fn statusbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let prism = p.is_prism();
        let phase = self.state.phase.as_str();
        let busy = matches!(phase, "checking" | "downloading" | "installing");
        let tone = match phase {
            "error" | "failed" => p.bad,
            "uptodate" | "updated" => p.good,
            "checking" | "downloading" | "installing" => p.sky,
            _ => p.ink3,
        };
        let mono_font = cx.theme().mono_font_family.clone();
        let line = {
            let text = self.state.display_text();
            if text.is_empty() {
                i18n::t("main.badge.idle")
            } else {
                text
            }
        };

        // 状态点：refined 5px；prism 8px + 1.5px 描边。忙碌时 1.2s 往返脉冲
        let dot_size = if prism { 8. } else { 5. };
        let mut base_dot = div()
            .size(px(dot_size))
            .rounded_full()
            .bg(tone)
            .flex_none();
        if prism {
            base_dot = base_dot
                .size(px(dot_size + 3.))
                .border_1()
                .border_color(p.line2);
        }
        let dot = if busy {
            crate::widgets::busy_pulse("status-dot-pulse", base_dot)
        } else {
            base_dot.into_any_element()
        };

        crate::shared_ui::statusbar_frame(&p).w_full().child(dot)
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .when(prism, |el| {
                        el.font_weight(crate::widgets::W700).text_color(p.ink)
                    })
                    .when(!prism, |el| el.text_color(p.ink2))
                    .whitespace_nowrap()
                    .child(line),
            )
            // 竖分隔线（mygo 同款）
            .child(div().w(px(1.)).h(px(10.)).bg(p.line2).mx(px(2.)).flex_none())
            .child(div().whitespace_nowrap().child(format!(
                "{} {}",
                i18n::t("nav.lastCheck"),
                if self.state.last_check_at.is_empty() {
                    i18n::t("common.notProbed")
                } else {
                    self.state.last_check_at.clone()
                }
            )))
            .child(div().flex_1())
            .when(self.app_update.is_some(), |el| {
                let ver = self
                    .app_update
                    .as_ref()
                    .map(|u| u.version.clone())
                    .unwrap_or_default();
                el.child(
                    h_flex()
                        .id("status-new")
                        .gap_1()
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(move |style| style.bg(p.accent_soft))
                        .text_color(p.accent_text)
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::About, cx)))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(crate::widgets::W600)
                                .whitespace_nowrap()
                                .child(i18n::tf("statusbar.hasNew", &[ver])),
                        ),
                )
            })
            .child(
                // 消息记录入口:最近 100 条 toast 历史
                crate::widgets::with_tip(
                    div()
                    .id("statusbar-log")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(p.ink3)
                    .hover(|s| s.bg(p.hover).text_color(p.ink))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = true;
                        cx.notify();
                    }))
                    .child(crate::widgets::icon("infoCircle", true, 14.).text_color(p.ink3)),
                    i18n::t("statusbar.logTitle"),
                ),
            )
            .child(
                div()
                    .font_family(mono_font)
                    .text_size(px(11.))
                    .child(format!("v{}", trovepal_core::service::APP_VERSION)),
            )
    }

    /// 消息记录浮层:最近 100 条 toast(新→旧)。
    pub(super) fn content(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = match self.page {
            #[cfg(feature = "swf")]
            Page::ModTools => match &self.mod_tools {
                Some(mt) => mt.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Page::Tools => match &self.tools {
                Some(tools) => tools.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Page::LangParser => match &self.lang_parser {
                Some(lp) => lp.clone().into_any_element(),
                None => div().into_any_element(),
            },
            Page::Swf => match &self.swf {
                Some(swf) => swf.clone().into_any_element(),
                None => div().into_any_element(),
            },
            #[cfg(not(feature = "swf"))]
            Page::Swf => div().into_any_element(),
            Page::Main => self.page_main(cx).into_any_element(),
            Page::Launch => self.page_launch(window, cx).into_any_element(),
            Page::Mods => self.page_mods(window, cx).into_any_element(),
            Page::Catalog => self.page_catalog(window, cx).into_any_element(),
            Page::Settings => self.page_settings(window, cx).into_any_element(),
            Page::Feedback => self.page_feedback(window, cx).into_any_element(),
            Page::About => self.page_about(window, cx).into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(body)
    // 切页进场改由 pages::stagger 逐块错峰（web .page>* page-item-in），整页动画移除
    }

    /// 字体预览：把字体字节注册进文本系统，再用它的 family 渲染样例。
    /// 读盘+ttf 解析在后台做（点的是设置页字体行，字体文件不小），注册与
    /// 状态更新回 UI 线程。
    pub(crate) fn notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let note = self.note.clone().unwrap_or_default();
        let has = self.note.is_some();
        h_flex()
            .when(has, |el| {
                el.gap_2()
                    .px_3()
                    .py_2()
                    .mb_3()
                    .rounded_md()
                    .bg(theme.muted)
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(Icon::new(IconName::Info).small())
                    .child(div().flex_1().child(note))
                    .child(
                        Button::new("notice-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.note = None;
                                cx.notify();
                            })),
                    )
            })
            .when(!has, |el| el)
    }
}

pub(super) fn thumb_range(top: usize, height: f32, len: usize) -> std::ops::Range<usize> {
    let count = (height / crate::pages::mods::MOD_ROW_H_BASE).ceil() as usize;
    let top = top.min(len);
    top.saturating_sub(4)..(top + count.max(8) + 4).min(len)
}
