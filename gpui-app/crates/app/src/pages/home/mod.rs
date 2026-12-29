//! 主页（汉化更新）。
//!
//! 对齐 mygo `internal/view/page_main.go`：
//! - 状态主卡 hero 双形态（refined 左缘色条 / prism 右侧装饰栏 7 积木）；
//! - 旧版 Inno 安装横幅（卸载流程）；
//! - 安装目标卡（≥2 目标时分段控件 + toast + 重检查）；
//! - 游戏设置面板（目录行 + 语言/字体两列单选列表，146px 内滚）。

pub(crate) use gpui_kit::base::{h_flex, v_flex};
pub(crate) use gpui_kit::component::{scroll::ScrollableElement as _};
pub(crate) use gpui_kit::px;
pub(crate) use gpui_kit::prelude::FluentBuilder as _;
pub(crate) use gpui_kit::{
    AnyElement, Context, Div, IntoElement, ParentElement as _, SharedString,
    InteractiveElement as _, StatefulInteractiveElement as _, Styled as _, div,
};
pub(crate) use trovepal_core::gamedir;
pub(crate) use trovepal_core::i18n;
pub(crate) use trovepal_core::updater::State;

pub(crate) use crate::shell::AppShell;
pub(crate) use crate::theme::{Palette, Tone};
pub(crate) use crate::widgets::{self};

/// 主页派生值（mygo mainView 头部计算段的结构化版本）。
pub(super) struct MainDerived {
    show_progress: bool,
    actions_disabled: bool,
    download_disabled: bool,
    offer_update: bool,
    newer_pill: bool,
    is_idle: bool,
    is_latest: bool,
    hero_title: String,
    hero_tip: String,
    pct: i32,
    /// 已下载字节（0 = 没在下载）
    downloaded_bytes: u64,
    /// 本次下载总字节（0 = 服务器没给长度）
    total_bytes: u64,
    download_label: String,
    check_label: String,
    hero_tone: &'static str,
    badge_text: String,
    badge_tone: Tone,
}

/// mygo verLabel：未知版本显示 —。
fn ver_label(v: String) -> String {
    if v.is_empty() || v == "-" {
        "—".to_string()
    } else {
        format!("v{v}")
    }
}

/// mygo heroTitleParts：把「正文（后缀）」拆成两段，prism 标题用小字渲染后缀。
fn hero_title_parts(s: &str) -> (String, String) {
    for (open, close) in [("(", ")"), ("（", "）")] {
        if let Some(i) = s.rfind(open) {
            if i > 0 && s.ends_with(close) {
                return (s[..i].trim().to_string(), s[i..].to_string());
            }
        }
    }
    (s.to_string(), String::new())
}

mod columns;
mod hero;
mod settings;

impl AppShell {
    pub(crate) fn palette(&self) -> Palette {
        crate::theme::palette(self.skin, self.cfg.theme != "light")
    }

    pub(super) fn main_derived(&self, state: &State) -> MainDerived {
        let show_progress = matches!(state.phase.as_str(), "downloading" | "installing");
        let actions_disabled = self.busy || state.phase == "installing";
        let download_disabled = actions_disabled || state.phase == "downloading";
        let latest_known = !state.latest_version.is_empty();
        let has_new = state.phase == "deferred" && latest_known;
        let offer_update = (has_new || show_progress) && latest_known;
        let newer_pill = has_new || show_progress;
        let is_idle = state.phase == "idle";
        let is_latest = matches!(state.phase.as_str(), "uptodate" | "updated")
            && !state.current_version.is_empty()
            && latest_known
            && state.current_version == state.latest_version;
        let mut hero_title = state.display_text();
        if is_latest {
            hero_title = i18n::t("main.updatedLatest");
        } else if hero_title.is_empty() {
            hero_title = i18n::t("common.loading");
        }
        let hero_tip = if has_new || show_progress {
            i18n::t("main.downloadHint")
        } else {
            i18n::t("main.checkHint")
        };
        let pct = ((state.progress + 0.5) as i32).clamp(0, 100);
        let download_label = match state.phase.as_str() {
            "downloading" => i18n::t("main.downloading"),
            "installing" => i18n::t("main.installing"),
            _ => i18n::tf("main.downloadBtn", std::slice::from_ref(&state.latest_version)),
        };
        let check_label = if self.busy {
            i18n::t("main.checking")
        } else {
            i18n::t("main.checkBtn")
        };
        let hero_tone = if has_new {
            "new"
        } else if state.phase == "error" {
            "error"
        } else if matches!(state.phase.as_str(), "uptodate" | "updated") {
            "ok"
        } else if is_idle {
            "idle"
        } else {
            "busy"
        };
        let (badge_text, badge_tone) = match state.phase.as_str() {
            "downloading" | "installing" => (state.display_text(), Tone::Brand),
            "deferred" => (
                i18n::tf("main.badge.hasNew", std::slice::from_ref(&state.latest_version)),
                Tone::Brand,
            ),
            "uptodate" | "updated" => (i18n::t("main.badge.uptodate"), Tone::Jade),
            "error" | "failed" => (i18n::t("main.badge.error"), Tone::Ruby),
            "idle" => (i18n::t("main.badge.idle"), Tone::None),
            _ => (i18n::t("main.badge.checking"), Tone::Sky),
        };
        MainDerived {
            show_progress,
            actions_disabled,
            download_disabled,
            offer_update,
            newer_pill,
            is_idle,
            is_latest,
            hero_title,
            hero_tip,
            pct,
            downloaded_bytes: state.downloaded_bytes,
            total_bytes: state.total_bytes,
            download_label,
            check_label,
            hero_tone,
            badge_text,
            badge_tone,
        }
    }

    pub(super) fn phase_dot(&self, state: &State) -> gpui_kit::Hsla {
        let p = self.palette();
        match state.phase.as_str() {
            "error" | "failed" => p.bad,
            "uptodate" | "updated" => p.good,
            "checking" | "downloading" | "installing" => p.sky,
            _ => p.ink3,
        }
    }

    pub(crate) fn page_main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = &self.palette();
        let prism = p.is_prism();
        let d = self.main_derived(&self.state);

        // 页头右侧徽章：refined 圆点徽章 / prism 贴纸（对勾用于 ok 态）
        let badge_el: AnyElement = if prism {
            let bg = match d.badge_tone {
                Tone::Brand | Tone::Amber => p.sun,
                Tone::Ruby => p.coral,
                Tone::Jade => p.mint,
                Tone::None => p.panel,
                _ => p.purple,
            };
            let mut b = widgets::sticker_badge(p, d.badge_text.clone(), bg);
            if d.hero_tone == "ok" {
                b = b.child(widgets::icon("check", false, 13.).text_color(p.sticker_ink()));
            } else {
                b = b
                    .child(widgets::icon("spark", false, 13.).text_color(p.sticker_ink()));
            }
            b.into_any_element()
        } else {
            let (fg, border, bg) = p.tone_colors(d.badge_tone);
            widgets::badge(p, d.badge_text.clone(), fg, border, bg, true, false).into_any_element()
        };

        let gap = if prism { 12. } else { 10. };
        let body = crate::shared_ui::page_scroll_frame(p, "home-scroll")
            .track_scroll(&self.page_scroll)
            .child(crate::pages::stagger(
                "main",
                0,
                crate::pages::page_header_with_actions(
                    p,
                    i18n::t("nav.main"),
                    i18n::t("main.subtitle"),
                    "main",
                    Some(badge_el),
                ),
            ))
            .child(crate::pages::stagger("main", 1, div().child(self.notice(cx))))
            .child(crate::pages::stagger("main", 2, self.legacy_banner(p, cx)))
            .child(crate::pages::stagger(
                "main",
                3,
                v_flex()
                    .gap(px(gap))
                    .child(self.hero(p, cx))
                    .child(self.game_settings(p, cx)),
                ),
            )
            .child(div().h(px(8.)));
        div()
            .relative()
            .size_full()
            .child(body)
            .child(crate::pages::page_scrollbar(&self.page_scroll, "home-sb"))
    }

    /// 旧版安装提示（mygo legacyBanner）：Inno 旧汉化 + 早期程序本体 + 直升残留,
    /// 前两者可在主页直接卸载;残留走「清理安装记录」(不跑旧卸载器)。
    pub(super) fn legacy_banner(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        if self.legacy.is_empty()
            && self.legacy_early.is_empty()
            && self.legacy_residue.is_none()
        {
            return div();
        }
        let prism = p.is_prism();
        let mut boxel = h_flex()
            .w_full()
            .items_start()
            .gap(px(10.))
            .py(px(11.))
            .px(px(14.))
            .rounded(px(if prism { 16. } else { 8. }))
            .mb(px(10.));
        if prism {
            boxel = boxel
                .border_2()
                .border_color(p.line2)
                .bg(p.tint_coral)
                .shadow(widgets::hard_shadow(p, 3.));
        } else {
            boxel = boxel
                .border_1()
                .border_color(p.bad.opacity(0.35))
                .bg(p.bad.opacity(0.07));
        }
        let mut rows = v_flex().flex_1().min_w_0().gap(px(4.));
        // 只剩直升残留时横幅标题换成「安装记录残留」(语义是清理不是卸载)
        let residue_only = self.legacy.is_empty() && self.legacy_early.is_empty();
        rows = rows
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(widgets::W650)
                    .text_color(p.bad_text)
                    .child(if residue_only {
                        i18n::t("legacy.residueTitle")
                    } else {
                        i18n::t("settings.legacyTitle")
                    }),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.ink2)
                    .child(if residue_only {
                        match self.legacy_residue.as_ref() {
                            Some(res) => i18n::tf(
                                "legacy.residueText",
                                &[res.version.clone(), res.dir.clone()],
                            ),
                            None => i18n::t("settings.legacyHint"),
                        }
                    } else {
                        i18n::t("settings.legacyHint")
                    }),
            );
        for it in &self.legacy {
            let id = it.id.clone();
            let idkey = id.clone();
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!("legacy-{idkey}")))
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .mt(px(4.))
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
                                            .child(it.display_name.clone()),
                                    )
                                    .when(!it.display_version.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .font_family(widgets::MONO_FONT)
                                                .text_size(px(11.5))
                                                .text_color(p.ink3)
                                                .child(format!("v{}", it.display_version)),
                                        )
                                    }),
                            )
                            .when(!it.install_location.is_empty(), |el| {
                                let loc = it.install_location.clone();
                                el.child(
                                    widgets::link(
                                        p,
                                        SharedString::from(format!("loc-{idkey}")),
                                        loc.clone(),
                                        true,
                                        move |this, _window, cx| this.open_path(loc.clone(), cx),
                                        cx,
                                    ),
                                )
                            })
                            .when(!it.junk_files.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.ink3)
                                        .child(i18n::tf(
                                            "settings.legacyJunk",
                                            &[it.junk_files.join(", ")],
                                        )),
                                )
                            })
                            .when(it.uninstaller_missing, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.ink3)
                                        .child(i18n::t("settings.legacyMissingNote")),
                                )
                            }),
                    )
                    .child({
                        let label = if self.legacy_busy {
                            i18n::t("settings.legacyUninstalling")
                        } else if it.uninstaller_missing {
                            // 卸载器已丢失:动作是「清除记录」而非「卸载」,非危险级
                            i18n::t("settings.legacyCleanup")
                        } else {
                            i18n::t("settings.legacyUninstall")
                        };
                        let rid = id.clone();
                        let btn = widgets::button("legacy-uninstall")
                            .small()
                            .label(label)
                            .disabled(self.legacy_busy);
                        let btn = if it.uninstaller_missing {
                            btn
                        } else {
                            btn.danger()
                        };
                        btn.render(p)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ask_uninstall_legacy(rid.clone(), cx)
                            }))
                    }),
            );
        }
        // 早期程序本体(Wails/Go 版)的卸载入口(原在设置页,移到此处统一处理)
        for inst in &self.legacy_early {
            let dir = inst.dir.clone();
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "legacy-early-{}",
                        inst.dir
                    )))
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .mt(px(4.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(widgets::W600)
                                    .child(if inst.display_name.is_empty() {
                                        inst.dir.clone()
                                    } else {
                                        inst.display_name.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.ink3)
                                    .child(inst.dir.clone()),
                            ),
                    )
                    .child({
                        let label = if self.legacy_busy {
                            i18n::t("settings.legacyUninstalling")
                        } else {
                            i18n::t("settings.legacyUninstall")
                        };
                        widgets::button("legacy-early-uninstall")
                            .danger()
                            .small()
                            .label(label)
                            .disabled(self.legacy_busy)
                            .render(p)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ask_uninstall_legacy_dir(dir.clone(), cx)
                            }))
                    }),
            );
        }
        // 直升残留(注册表条目/旧卸载器):「清理记录」是非危险动作,不跑旧卸载器
        if let Some(res) = self.legacy_residue.clone() {
            let ver = res.version.clone();
            rows = rows.child(
                h_flex()
                    .id(SharedString::from(format!("legacy-residue-{}", res.dir)))
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .mt(px(4.))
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
                                            .child(i18n::tf(
                                                "legacy.residueRow",
                                                &[ver],
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.ink3)
                                    .child(res.dir.clone()),
                            ),
                    )
                    .child({
                        widgets::button("legacy-residue-cleanup")
                            .small()
                            .label(i18n::t("legacy.residueOk"))
                            .render(p)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ask_cleanup_residue(cx)
                            }))
                    }),
            );
        }
        boxel
            .child(widgets::icon("warn", !prism, 17.).text_color(p.bad_text))
            .child(rows)
    }

    /// 启动卡片：只负责打开 Glyph，不做任何加速。
    pub(super) fn launch_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let prism = p.is_prism();
        let mut card = h_flex()
            .w_full()
            .items_center()
            .gap(px(11.))
            .min_h(px(46.))
            .py_2()
            .px(px(if prism { 14. } else { 12. }))
            .rounded(px(if prism { 16. } else { 8. }));
        if prism {
            card = card
                .border_2()
                .border_color(p.line2)
                .bg(p.panel)
                .shadow(widgets::hard_shadow(p, 3.));
        } else {
            card = card.border_1().border_color(p.line).bg(p.panel);
        }

        card.child(self.icon_tile(p, "power", 26., true))
            .child(
                v_flex()
                    .gap(px(1.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(widgets::W600)
                            .text_color(p.ink2)
                            .child(i18n::t("home.launchTitle")),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(i18n::t("home.launchDesc")),
                    ),
            )
            .child(
                widgets::button("launch-glyph")
                    .primary()
                    .icon("power")
                    .label(i18n::t("home.launchBtn"))
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.launch_glyph_bg(cx))),
            )
    }

    /// 加速服务卡片：勾选「加速服务」总开关 + 两个独立组件。
    /// 运行中只展示实际状态，子项不可改；停止后调整选择。
    pub(super) fn service_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let prism = p.is_prism();
        let mut card = h_flex()
            .w_full()
            .items_center()
            .gap(px(11.))
            .min_h(px(46.))
            .py_2()
            .px(px(if prism { 14. } else { 12. }))
            .rounded(px(if prism { 16. } else { 8. }));
        if prism {
            card = card
                .border_2()
                .border_color(p.line2)
                .bg(p.panel)
                .shadow(widgets::hard_shadow(p, 3.));
        } else {
            card = card.border_1().border_color(p.line).bg(p.panel);
        }

        // 应用中的 hosts 块 IP 优先于“上次检测”缓存
        let applied = self.hosts_status.applied;
        let applied_ip = self.hosts_status.ip.trim();
        let cfg_ip = self.cfg.hosts_accel_ip.trim();
        let ip = if applied && !applied_ip.is_empty() {
            applied_ip
        } else {
            cfg_ip
        };
        let mbps = if ip.is_empty() {
            None
        } else {
            self.hosts_last
                .as_ref()
                .filter(|d| d.ip == ip)
                .map(|d| d.mbps)
                .or_else(|| {
                    if cfg_ip == ip && self.cfg.hosts_accel_kbps > 0 {
                        Some(self.cfg.hosts_accel_kbps as f64 / 1000.0)
                    } else {
                        None
                    }
                })
        };
        let with_ip = |base: String| {
            if ip.is_empty() {
                base
            } else if let Some(mbps) = mbps {
                format!("{base} · {ip} · {mbps:.1} MB/s")
            } else {
                format!("{base} · {ip}")
            }
        };

        let game_active = self.game_update_active();
        let captcha_active = self.captcha_active();
        let active = game_active || captcha_active;
        let busy = self.hosts_busy || self.captcha_busy;
        let locked = active || busy;
        let game_selected = self.cfg.accel_game_update;
        let captcha_selected = self.cfg.accel_captcha;
        let both_selected = game_selected && captcha_selected;

        let (status_text, fg, border, bg) = if self.hosts_status.uu_conflict {
            (
                i18n::t("home.launchStatusUu"),
                p.bad_text,
                p.bad.opacity(0.35),
                p.bad.opacity(0.08),
            )
        } else if game_active && captcha_active {
            (
                i18n::t("home.launchStatusAccelerating"),
                p.good_text,
                p.good.opacity(0.35),
                p.good.opacity(0.08),
            )
        } else if captcha_active {
            (
                i18n::t("home.launchStatusCaptchaRunning"),
                p.good_text,
                p.good.opacity(0.35),
                p.good.opacity(0.08),
            )
        } else if game_active {
            (
                with_ip(i18n::t("home.launchStatusHostsApplied")),
                p.good_text,
                p.good.opacity(0.35),
                p.good.opacity(0.08),
            )
        } else {
            (
                i18n::t("home.launchStatusOff"),
                p.ink3,
                p.line,
                p.input,
            )
        };

        // 「加速服务」= 全选/全不选；勾选只改选择，不启动
        let master = widgets::check_row(
            p,
            "accel-master",
            i18n::t("home.serviceTitle"),
            both_selected,
            locked,
            true,
        );
        let master = if locked {
            master
        } else {
            master.on_click(
                cx.listener(move |this, _, _, cx| {
                    this.set_accel_all_selected(!both_selected, cx)
                }),
            )
        };

        let game_row = widgets::check_row(
            p,
            "accel-game",
            i18n::t("home.accelGameUpdate"),
            game_selected,
            locked,
            false,
        );
        let game_row = if locked {
            game_row
        } else {
            game_row.on_click(
                cx.listener(move |this, _, _, cx| {
                    this.set_accel_game_selected(!game_selected, cx)
                }),
            )
        };

        let captcha_row = widgets::check_row(
            p,
            "accel-captcha",
            i18n::t("home.accelCaptcha"),
            captcha_selected,
            locked,
            false,
        );
        let captcha_row = if locked {
            captcha_row
        } else {
            captcha_row.on_click(
                cx.listener(move |this, _, _, cx| {
                    this.set_accel_captcha_selected(!captcha_selected, cx)
                }),
            )
        };

        let hint = if active {
            i18n::t("home.accelHintActive")
        } else if !game_selected && !captcha_selected {
            i18n::t("home.accelHintEmpty")
        } else if both_selected {
            i18n::t("home.serviceDesc")
        } else if game_selected {
            i18n::t("home.serviceUpdateDesc")
        } else {
            i18n::t("home.serviceCaptchaSelectedDesc")
        };

        let label = if busy {
            i18n::t("home.launchBusy")
        } else if active {
            i18n::t("home.accelStop")
        } else {
            i18n::t("home.accelStart")
        };
        let mut btn = widgets::button("accel-run")
            .icon(if active { "power" } else { "spark" })
            .label(label)
            .tip(if active {
                i18n::t("home.accelStopTip")
            } else {
                i18n::t("home.accelStartTip")
            })
            .busy(busy)
            .disabled(busy || (!active && !game_selected && !captcha_selected));
        btn = if active {
            btn.danger()
        } else {
            btn.kind(widgets::BtnKind::Success)
        };

        let tree = v_flex()
            .gap(px(5.))
            .child(master)
            .child(
                v_flex()
                    .ml(px(9.))
                    .pl(px(12.))
                    .border_l_1()
                    .border_color(p.line)
                    .gap(px(5.))
                    .child(game_row)
                    .child(captcha_row),
            )
            .child(
                div()
                    .pl(px(23.))
                    .text_size(px(10.5))
                    .text_color(p.ink3)
                    .child(hint),
            );

        card.child(self.icon_tile(p, "spark", 26., true))
            .child(v_flex().flex_1().min_w_0().child(tree))
            .child(widgets::badge(
                p,
                status_text,
                fg,
                border,
                bg,
                true,
                false,
            ))
            .child(
                btn.render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.accelerate_toggle_bg(cx))),
            )
    }

    /// 小图标方块（mygo iconTile：refined 面板底细边；prism TintSun 色块）。
    pub(super) fn icon_tile(&self, p: &Palette, ico: &'static str, size: f32, prism_tint: bool) -> Div {
        let prism = p.is_prism();
        let tint = prism && prism_tint;
        let mut t = div()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(if prism { 9. } else { 7. }))
            .flex_none();
        if tint {
            t = t
                .border_2()
                .border_color(p.line2)
                .bg(p.tint_sun)
                .child(widgets::icon(ico, false, size * 0.56).text_color(p.ink_sun));
        } else {
            t = t
                .border_1()
                .border_color(p.line)
                .bg(p.panel2)
                .child(widgets::icon(ico, !prism, size * 0.56).text_color(p.ink3));
        }
        t
    }

    /// 字体删除的危险确认（mygo askDeleteFont）。
    pub(super) fn ask_delete_font(&mut self, file: String, cx: &mut Context<Self>) {
        let title = i18n::t("main.fontDelete");
        let text = i18n::tf("main.fontDeleteConfirm", std::slice::from_ref(&file));
        let ok = i18n::t("common.delete");
        self.ask_confirm(
            title,
            text,
            ok,
            true,
            Box::new(move |this, cx| {
                let f = file.clone();
                this.spawn_action(cx, move |svc| {
                    svc.delete_font(&f)?;
                    Ok(i18n::tf("main.fontDeletedOk", std::slice::from_ref(&f)))
                });
            }),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::hero_title_parts;

    #[test]
    fn splits_halfwidth_parenthetical() {
        let (main, tail) = hero_title_parts("TrovePal Tools (v1.0.3)");
        assert_eq!(main, "TrovePal Tools");
        assert_eq!(tail, "(v1.0.3)");
    }

    #[test]
    fn splits_fullwidth_parenthetical() {
        let (main, tail) = hero_title_parts("TrovePal 汉化工具（1.0.3）");
        assert_eq!(main, "TrovePal 汉化工具");
        assert_eq!(tail, "（1.0.3）");
    }

    #[test]
    fn leaves_plain_title_alone() {
        let (main, tail) = hero_title_parts("TrovePal Tools");
        assert_eq!(main, "TrovePal Tools");
        assert_eq!(tail, "");
    }

    #[test]
    fn ignores_unbalanced_parens() {
        // 有括号但没在结尾闭合 → 整串当标题，不做拆分
        let (main, tail) = hero_title_parts("Tools (beta");
        assert_eq!(main, "Tools (beta");
        assert_eq!(tail, "");
        // 括号在开头（i == 0）也不拆
        let (main2, tail2) = hero_title_parts("(empty)");
        assert_eq!(main2, "(empty)");
        assert_eq!(tail2, "");
    }
}
