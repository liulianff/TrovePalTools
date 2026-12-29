//! 设置页。
//!
//! 对齐 mygo `page_settings.go`：分组面板（启动/外观与语言/默认游戏配置/
//! 自定义安装路径/用户数据）+ setLine 行形态 + 头部「已保存」徽章与「返回」。
//! 开关类切换即存；自定义路径保留显式保存（GPUI Input 无防抖事件回调的
//! 能力边界，与 mygo 的键入即存不同，见 README 偏差记录）。

use std::time::{Duration, Instant};

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{
    ActiveTheme as _, Theme, ThemeMode,
    input::Input,
};
use gpui_kit::px;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
};
use trovepal_core::{config, diag, gamedir, i18n};

use crate::pages::t_or;
use crate::shell::{AppShell, SettingsTab};
use crate::theme::Palette;
use crate::widgets;

impl AppShell {
    pub(crate) fn page_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let p = self.palette();

        // 头部动作：已保存徽章(1.8s)——侧栏常驻，移除冗余「返回」按钮
        let saved_recent = self
            .saved_at
            .map(|t| t.elapsed() < Duration::from_millis(1800))
            .unwrap_or(false);
        let actions = h_flex()
            .items_center()
            .gap(px(7.))
            .when(saved_recent, |el| {
                el.child(
                    h_flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(22.))
                        .px_2()
                        .rounded(p.radius_sm())
                        .text_color(p.good_text)
                        .border_1()
                        .border_color(p.good.opacity(0.35))
                        .bg(p.good.opacity(0.10))
                        .child(widgets::icon("check", true, 11.).text_color(p.good_text))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(widgets::W600)
                                .child(i18n::t("settings.saved")),
                        ),
                )
            })
            .into_any_element();

        let tab_items = [
            ("general", i18n::t("settings.tabGeneral")),
            ("accel", i18n::t("settings.tabAccel")),
            ("look", i18n::t("settings.tabLook")),
            ("install", i18n::t("settings.tabInstall")),
            ("data", i18n::t("settings.tabData")),
        ];
        let nav_items = tab_items
            .into_iter()
            .map(|(id, label)| {
                let active = self.settings_tab.id() == id;
                let tab_id: &'static str = id;
                crate::views::settings::sub_nav_item(&p, tab_id, label, active)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_settings_tab(tab_id, cx)))
                    .into_any_element()
            })
            .collect();

        let panel_content = match self.settings_tab {
            SettingsTab::General => v_flex()
                .gap(px(12.))
                .child(self.settings_startup(&p, cx))
                .into_any_element(),
            SettingsTab::Accel => v_flex()
                .gap(px(12.))
                .child(self.settings_hosts(&p, cx))
                .child(self.settings_captcha(&p, cx))
                .into_any_element(),
            SettingsTab::Look => v_flex()
                .gap(px(12.))
                .child(self.settings_look(&p, window, cx))
                .into_any_element(),
            SettingsTab::Install => v_flex()
                .gap(px(12.))
                .child(self.settings_target(&p, cx))
                .child(self.settings_paths(&p, &theme, window, cx))
                .into_any_element(),
            SettingsTab::Data => v_flex()
                .gap(px(12.))
                .child(self.settings_data(&p, cx))
                .into_any_element(),
        };

        let body = crate::shared_ui::page_scroll_frame(&p, "settings-scroll")
            .track_scroll(&self.page_scroll)
            .child(crate::pages::stagger(
                "settings",
                0,
                crate::pages::page_header_with_actions(
                    &p,
                    i18n::t("settings.title"),
                    i18n::t("settings.subtitle"),
                    "settings",
                    Some(actions),
                ),
            ))
            .child(crate::pages::stagger("settings", 1, div().child(self.notice(cx))))
            .child(crate::pages::stagger(
                "settings",
                2,
                crate::views::settings::layout(&p, nav_items, panel_content),
            ));
        div()
            .relative()
            .size_full()
            .child(body)
            .child(crate::pages::page_scrollbar(&self.page_scroll, "settings-sb"))
    }

    pub(crate) fn set_settings_tab(&mut self, id: &str, cx: &mut Context<Self>) {
        let tab = SettingsTab::from_id(id);
        if self.settings_tab == tab {
            return;
        }
        self.settings_tab = tab;
        // 换 tab 后内容高度变化，直接把滚动位置归零
        self.page_scroll = gpui_kit::ScrollHandle::default();
        if tab == SettingsTab::Data {
            self.refresh_cache_usage_bg(cx);
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- 分组骨架

    /// 分组:小标题 + 面板(mygo settingsGroup)。
    pub(super) fn settings_group(&self, p: &Palette, ico: &'static str, label: String, body: Div) -> Div {
        crate::shared_ui::settings_group(p, ico, label, body)
    }

    /// 一行设置(mygo setLine):左标题+说明,右控件。
    /// web:行高 46;prism 行间 2px 虚线分隔,refined 1px 实线。
    pub(super) fn set_line(
        &self,
        p: &Palette,
        key: &'static str,
        title: String,
        desc: String,
        ctl: AnyElement,
    ) -> gpui_kit::Stateful<Div> {
        crate::shared_ui::set_line(p, key, title, desc, ctl)
    }

    // ---------------------------------------------------------------- 启动

    fn settings_startup(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let autostart = widgets::toggle(
            p,
            "set-autostart",
            self.cfg.auto_start,
            false,
            false,
            |this, on, cx| {
                let mut cfg = this.cfg.clone();
                cfg.auto_start = on;
                this.apply_config(cfg, cx);
            },
            cx,
        );
        let interval_active = if self.cfg.check_interval_ms == 1_800_000 {
            "1800000"
        } else if self.cfg.check_interval_ms == 7_200_000 {
            "7200000"
        } else {
            "3600000"
        };
        let interval = widgets::segmented(
            p,
            "set-interval",
            vec![
                widgets::seg_opt("1800000", i18n::t("settings.interval30m")),
                widgets::seg_opt("3600000", i18n::t("settings.interval1h")),
                widgets::seg_opt("7200000", i18n::t("settings.interval2h")),
            ],
            interval_active,
            true,
            |this, id, _window, cx| {
                let mut cfg = this.cfg.clone();
                cfg.check_interval_ms = id.parse().unwrap_or(3_600_000);
                this.apply_config(cfg, cx);
            },
            cx,
        );
        self.settings_group(
            p,
            "power",
            i18n::t("settings.secStartup"),
            v_flex()
                .w_full()
                .child(self.set_line(
                    p,
                    "autostart",
                    i18n::t("settings.autoStart"),
                    i18n::t("settings.autoStartHint"),
                    autostart.into_any_element(),
                ))
                .when(self.cfg.auto_start && self.autostart_blocked, |el| {
                    el.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .px(px(2.))
                            .pb_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .text_color(p.bad_text)
                                    .child(i18n::t("settings.autoStartBlocked")),
                            )
                            .child(
                                widgets::button("set-autostart-repair")
                                    .small()
                                    .label(i18n::t("settings.autoStartRepair"))
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.repair_autostart(cx);
                                    })),
                            ),
                    )
                })
                .child(self.set_line(
                    p,
                    "interval",
                    i18n::t("settings.checkInterval"),
                    i18n::t("settings.checkIntervalHint"),
                    interval.into_any_element(),
                )),
        )
    }

    // ---------------------------------------------------------------- 启动与网络加速

    pub(super) fn settings_hosts(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        // 已应用的 hosts 块 IP 优先；配置里的 IP 只是“上次检测”，可能尚未应用
        let applied_ip = self.hosts_status.ip.trim();
        let cfg_ip = self.cfg.hosts_accel_ip.trim();
        let ip = if self.hosts_status.applied && !applied_ip.is_empty() {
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
        let auth = self
            .hosts_last
            .as_ref()
            .filter(|d| d.ip == ip)
            .map(|d| d.auth_ms)
            .unwrap_or(0);
        let status_text = if ip.is_empty() {
            i18n::t("settings.hostsNone")
        } else if let Some(mbps) = mbps {
            if auth > 0 {
                format!("{ip} · {mbps:.1} MB/s · auth {auth} ms")
            } else {
                format!("{ip} · {mbps:.1} MB/s")
            }
        } else {
            ip.to_string()
        };

        let buttons = h_flex()
            .gap(px(8.))
            .child(
                widgets::button("hosts-detect")
                    .small()
                    .icon("refresh")
                    .label(i18n::t("settings.hostsDetect"))
                    .busy(self.hosts_busy)
                    .tip(i18n::t("settings.hostsDetectTip"))
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.hosts_detect_bg(cx))),
            )
            .into_any_element();

        self.settings_group(
            p,
            "globe",
            i18n::t("settings.hostsSec"),
            v_flex()
                .w_full()
                .child(self.set_line(
                    p,
                    "hosts-status",
                    i18n::t("settings.hostsIp"),
                    status_text,
                    buttons,
                ))
                .when(self.hosts_status.uu_conflict, |el| {
                    el.child(
                        div()
                            .px(px(2.))
                            .pb_2()
                            .text_size(px(11.5))
                            .text_color(p.bad_text)
                            .child(i18n::t("settings.hostsUu")),
                    )
                })
                .child(
                    div()
                        .px(px(2.))
                        .pb_2()
                        .text_size(px(11.5))
                        .text_color(p.ink3)
                        .child(i18n::t("settings.hostsHint")),
                ),
        )
    }

    // ---------------------------------------------------------------- 外观与语言

    fn settings_look(&self, p: &Palette, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let dark = self.cfg.theme != "light";
        // UI 语言 chips
        let mut lang_row = h_flex().items_center().flex_wrap().gap(px(5.));
        for l in &self.ui_langs {
            let code = l.code.clone();
            let active = code == self.cfg.ui_lang;
            lang_row = lang_row.child(
                crate::shared_ui::mods_chip(
                    p,
                    gpui_kit::ElementId::from(SharedString::from(format!("uilang-{}", l.code))),
                    l.name.clone(),
                    active,
                    false,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.switch_ui_lang(&code, window, cx)
                })),
            );
        }
        let anim = widgets::toggle(
            p,
            "set-anim",
            self.cfg.animations,
            false,
            false,
            |this, on, cx| {
                let mut cfg = this.cfg.clone();
                cfg.animations = on;
                crate::theme::set_motion(on);
                this.apply_config(cfg, cx);
                this.push_toast(
                    i18n::t(if on { "toast.motionOn" } else { "toast.motionOff" }),
                    crate::overlay::Tone::Info,
                    cx,
                );
            },
            cx,
        );

        // 配色方案预设（与前端 Monolith global.css 对齐）
        let mut scheme_row = h_flex().items_center().flex_wrap().justify_end().gap(px(6.));
        for sc in crate::theme::AccentScheme::PRESETS {
            let active = self.theme_prefs.scheme == sc;
            let sw_color = gpui_kit::rgb(sc.swatch(dark));
            let border = if active { p.accent } else { p.line2 };
            let bg = if active { p.accent_soft } else { p.panel };
            scheme_row = scheme_row.child(
                h_flex()
                    .id(SharedString::from(format!("scheme-{}", sc.as_str())))
                    .items_center()
                    .gap(px(6.))
                    .h(px(26.))
                    .px(px(9.))
                    .rounded(p.radius_sm())
                    .border_1()
                    .border_color(border)
                    .bg(bg)
                    .cursor_pointer()
                    .hover(move |s| s.border_color(p.accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_accent_scheme(sc, cx)))
                    .child(div().size(px(10.)).rounded_full().bg(sw_color))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(if active {
                                widgets::W600
                            } else {
                                widgets::W400
                            })
                            .text_color(if active { p.ink } else { p.ink2 })
                            .child(sc.label()),
                    ),
            );
        }

        // 平日只显示紧凑色块 + Hex + 重置，点击展开浮动二维色盘
        let custom_row = self.render_color_trigger(p, cx);

        // 实时效果预览条：直观呈现当前强调色、圆角与字号的实际观感
        let preview_bar = h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .p(px(12.))
            .rounded(p.radius())
            .border_1()
            .border_color(p.line)
            .bg(p.bg)
            .child(
                widgets::button("theme-preview-btn")
                    .small()
                    .primary()
                    .label("主按钮")
                    .render(p),
            )
            .child(
                div()
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(p.radius_sm())
                    .bg(p.accent_soft)
                    .text_size(px(12.))
                    .font_weight(widgets::W600)
                    .text_color(p.ink)
                    .child("选中项"),
            )
            .child({
                let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Brand);
                widgets::badge(p, "新版本 v2.4".to_string(), fg, border, bg, true, false)
            })
            .child(
                // Switch ON 示意
                h_flex()
                    .w(px(32.))
                    .h(px(18.))
                    .p(px(2.))
                    .rounded_full()
                    .bg(p.accent)
                    .justify_end()
                    .items_center()
                    .child(div().size(px(14.)).rounded_full().bg(p.knob)),
            )
            .child(
                div()
                    .w(px(96.))
                    .child(widgets::progress(p, 65.0)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(widgets::W600)
                    .text_color(p.accent_text)
                    .child("强调文字"),
            );

        let radius_seg = widgets::segmented(
            p,
            "set-radius",
            vec![
                widgets::seg_opt("sharp", "锐利".to_string()),
                widgets::seg_opt("default", "标准".to_string()),
                widgets::seg_opt("soft", "柔和".to_string()),
            ],
            self.theme_prefs.radius.as_str(),
            true,
            |this, id, _window, cx| {
                this.set_radius_tier(crate::theme::RadiusTier::parse(id), cx);
            },
            cx,
        );

        let scale_seg = widgets::segmented(
            p,
            "set-scale",
            vec![
                widgets::seg_opt("compact", "紧凑".to_string()),
                widgets::seg_opt("default", "标准".to_string()),
                widgets::seg_opt("comfortable", "宽松".to_string()),
            ],
            self.theme_prefs.scale.as_str(),
            true,
            |this, id, _window, cx| {
                this.set_font_scale(crate::theme::FontScale::parse(id), cx);
            },
            cx,
        );

        self.settings_group(
            p,
            "globe",
            i18n::t("settings.secLook"),
            v_flex()
                .w_full()
                .child(self.set_line(
                    p,
                    "scheme",
                    "主题配色".to_string(),
                    "与前端网站 Monolith 表面和配色方案保持一致".to_string(),
                    scheme_row.into_any_element(),
                ))
                .child(self.set_line(
                    p,
                    "custom-accent",
                    "自定义强调色".to_string(),
                    "点击色块展开取色盘，支持拖出窗口范围，松手自动保存".to_string(),
                    custom_row.into_any_element(),
                ))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(6.))
                        .px(px(16.))
                        .py(px(12.))
                        .border_t_1()
                        .border_color(p.line)
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(widgets::W600)
                                .text_color(p.ink2)
                                .child("实时效果预览"),
                        )
                        .child(preview_bar),
                )
                .child(self.set_line(
                    p,
                    "radius",
                    "圆角风格".to_string(),
                    "控制卡片、按钮与输入框的圆角层级".to_string(),
                    radius_seg.into_any_element(),
                ))
                .child(self.set_line(
                    p,
                    "scale",
                    "界面字号".to_string(),
                    "按比例调整基础排版密度".to_string(),
                    scale_seg.into_any_element(),
                ))
                .child(self.set_line(
                    p,
                    "uilang",
                    i18n::t("settings.uiLang"),
                    i18n::t("settings.uiLangHint"),
                    v_flex()
                        .gap(px(5.))
                        .items_end()
                        .child(lang_row)
                        .child(
                            widgets::button("open-langs")
                                .small()
                                .icon("folder")
                                .label(i18n::t("settings.openLangsDir"))
                                .disabled(self.busy)
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Err(e) = this.service.open_langs_dir() {
                                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                                    }
                                }))
                                .into_any_element(),
                        )
                        .into_any_element(),
                ))
                .child(self.set_line(
                    p,
                    "anim",
                    i18n::t("settings.animations"),
                    i18n::t("settings.animationsHint"),
                    anim.into_any_element(),
                )),
        )
    }

    /// 切换界面语言(保存即生效;托盘 tooltip 与常驻输入框 placeholder 同步刷新)。
    pub(crate) fn switch_ui_lang(
        &mut self,
        code: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if code == self.cfg.ui_lang {
            return;
        }
        let mut cfg = self.cfg.clone();
        cfg.ui_lang = code.to_string();
        match self.service.save_config(cfg) {
            Ok(lang_changed) => {
                self.reload_config();
                self.ui_langs = i18n::langs();
                self.saved_at = Some(Instant::now());
                if lang_changed {
                    self.refresh_input_placeholders(window, cx);
                    let tip = format!(
                        "{} - {}",
                        trovepal_core::service::APP_NAME,
                        self.state.display_text()
                    );
                    trovepal_core::tray::set_tooltip(&tip);
                    let name = self
                        .ui_langs
                        .iter()
                        .find(|l| l.code == code)
                        .map(|l| l.name.clone())
                        .unwrap_or_else(|| code.to_string());
                    self.push_toast(
                        i18n::tf("toast.langSwitched", &[name]),
                        crate::overlay::Tone::Success,
                        cx,
                    );
                }
            }
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- 目标

    fn settings_target(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        if self.targets.is_empty() {
            return self.settings_group(
                p,
                "target",
                i18n::t("main.targetLabel"),
                v_flex()
                    .w_full()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .py(px(10.))
                            .px(px(8.))
                            .child(i18n::t("settings.targetsEmpty")),
                    ),
            );
        }
        let opts: Vec<widgets::SegOpt> = self
            .targets
            .iter()
            .map(|t| {
                let dir = t.dir.clone();
                let id: &'static str = match t.id.as_str() {
                    "SteamLive" => "SteamLive",
                    "SteamPTS" => "SteamPTS",
                    "GlyphLive" => "GlyphLive",
                    "GlyphPTS" => "GlyphPTS",
                    "CustomLive" => "CustomLive",
                    _ => "CustomPTS",
                };
                let mut o = widgets::seg_opt(id, gamedir::target_label_id(&t.id));
                if !dir.is_empty() {
                    o.tip = Some(dir.into());
                }
                o
            })
            .collect();
        let seg = widgets::segmented(
            p,
            "set-target",
            opts,
            &self.cfg.active_target,
            self.busy,
            |this, id, _window, cx| {
                let mut cfg = this.cfg.clone();
                cfg.active_target = id.to_string();
                this.apply_config(cfg, cx);
            },
            cx,
        );
        self.settings_group(
            p,
            "target",
            i18n::t("main.targetLabel"),
            v_flex()
                .w_full()
                .child(self.set_line(
                    p,
                    "curtarget",
                    i18n::t("settings.currentTarget"),
                    i18n::t("settings.currentTargetDesc"),
                    seg.into_any_element(),
                ))
                .child(
                    div()
                        .w_full()
                        // 这句是整页最长的一段说明（约 60 字）。铺满 1160px 时会成为
                        // 一条贯穿全宽的细长文本，眼睛要横跨整屏才能读完，也容易漏行。
                        // 限宽到 620px（约 40 字/行）后换成两行，符合正文可读行长。
                        .max_w(px(620.))
                        .pb(px(8.))
                        .text_size(px(11.5))
                        .text_color(p.ink3)
                        .child(i18n::t("settings.activeTargetHint")),
                ),
        )
    }

    // ---------------------------------------------------------------- 路径

    /// 只读路径行：检测结果 +「在资源管理器中打开」。
    fn path_line(
        &self,
        p: &Palette,
        open_id: &'static str,
        label: String,
        path: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let has = !path.trim().is_empty();
        let text = if has {
            path.to_string()
        } else {
            i18n::t("common.notDetected")
        };
        let mut row = h_flex()
            .w_full()
            .items_center()
            .gap(px(10.))
            .min_h(px(30.))
            .child(
                div()
                    .w(px(112.))
                    .flex_none()
                    .text_size(px(11.5))
                    .text_color(p.ink2)
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(10.8))
                    .text_color(if has { p.ink2 } else { p.ink3 })
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(text),
            );
        if has {
            let path = path.to_string();
            row = row.child(
                widgets::button(open_id)
                    .small()
                    .quiet()
                    .icon("folder")
                    .render(p)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.open_path(path.clone(), cx)),
                    ),
            );
        }
        row
    }

    fn settings_paths(
        &self,
        p: &Palette,
        theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let dir_of = |id: &str| {
            self.targets
                .iter()
                .find(|t| t.id == id)
                .map(|t| t.dir.clone())
                .unwrap_or_default()
        };
        let steam_live = dir_of("SteamLive");
        let steam_pts = dir_of("SteamPTS");
        let glyph_live = dir_of("GlyphLive");
        let glyph_pts = dir_of("GlyphPTS");
        let custom_live = gamedir::custom_game_dir(&self.cfg.custom_live, "Live");
        let custom_pts = gamedir::custom_game_dir(&self.cfg.custom_pts, "PTS");
        let launcher = self
            .targets
            .iter()
            .find(|t| t.id == self.cfg.active_target)
            .and_then(|t| trovepal_core::launch::resolve_launcher(&t.dir))
            .or_else(trovepal_core::gamedir::detect_glyph_launcher)
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        self.settings_group(
            p,
            "folder",
            i18n::t("settings.secPath"),
            v_flex()
                .w_full()
                .gap(px(8.))
                .py(px(8.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(widgets::W600)
                        .text_color(p.ink2)
                        .child(i18n::t("settings.secDetectedPaths")),
                )
                .child(self.path_line(
                    p,
                    "open-steam-live",
                    gamedir::target_label_id("SteamLive"),
                    &steam_live,
                    cx,
                ))
                .child(self.path_line(
                    p,
                    "open-steam-pts",
                    gamedir::target_label_id("SteamPTS"),
                    &steam_pts,
                    cx,
                ))
                .child(self.path_line(
                    p,
                    "open-glyph-live",
                    gamedir::target_label_id("GlyphLive"),
                    &glyph_live,
                    cx,
                ))
                .child(self.path_line(
                    p,
                    "open-glyph-pts",
                    gamedir::target_label_id("GlyphPTS"),
                    &glyph_pts,
                    cx,
                ))
                .child(self.path_line(
                    p,
                    "open-glyph-launcher",
                    i18n::t("settings.pathGlyphLauncher"),
                    &launcher,
                    cx,
                ))
                .when(!self.cfg.custom_live.trim().is_empty(), |el| {
                    el.child(self.path_line(
                        p,
                        "open-custom-live",
                        gamedir::target_label_id("CustomLive"),
                        &custom_live,
                        cx,
                    ))
                })
                .when(!self.cfg.custom_pts.trim().is_empty(), |el| {
                    el.child(self.path_line(
                        p,
                        "open-custom-pts",
                        gamedir::target_label_id("CustomPTS"),
                        &custom_pts,
                        cx,
                    ))
                })
                .child(div().w_full().h(px(1.)).bg(p.line).my(px(2.)))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(12.))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.ink2)
                                        .child(i18n::t("settings.customLive")),
                                )
                                .child(widgets::input_shell(
                                    p,
                                    widgets::input_focused(self.custom_live.clone(), cx, window),
                                    Input::new(&self.custom_live).focus_bordered(false),
                                )),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(5.))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.ink2)
                                        .child(i18n::t("settings.customPTS")),
                                )
                                .child(widgets::input_shell(
                                    p,
                                    widgets::input_focused(self.custom_pts.clone(), cx, window),
                                    Input::new(&self.custom_pts).focus_bordered(false),
                                )),
                        ),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(10.))
                        .pt(px(4.))
                        .pb(px(10.))
                        .child(
                            widgets::button("detect")
                                .small()
                                .icon("spark")
                                .label(i18n::t("settings.autoDetect"))
                                .render(p)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.auto_detect(window, cx)
                                })),
                        )
                        .child(
                            widgets::button("save-paths")
                                .small()
                                .primary()
                                .label(t_or("common.save", "保存"))
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| this.save_paths(cx))),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink3)
                                .min_w_0()
                                .child(i18n::t("settings.customDetectHint")),
                        ),
                )
                .when(theme.mode == ThemeMode::Dark, |el| el),
        )
    }

    // ---------------------------------------------------------------- 数据

    fn settings_data(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let data_dir = self
            .service
            .user_data_dir()
            .unwrap_or_else(|_| i18n::t("common.notDetected"));
        let has_dir = !data_dir.is_empty() && data_dir != i18n::t("common.notDetected");
        let log_path = diag::path();
        let has_log = log_path.is_file();
        let log_path = log_path.display().to_string();
        let log_dir = diag::dir().display().to_string();
        let log_value = if has_log {
            log_path.clone()
        } else {
            i18n::t("settings.logEmpty")
        };
        let dir_link: AnyElement = if has_dir {
            let dir = data_dir.clone();
            widgets::link(p, "user-dir", dir.clone(), true, move |this, _window, cx| {
                this.open_path(dir.clone(), cx)
            }, cx)
            .into_any_element()
        } else {
            div().into_any_element()
        };
        let report_usage = widgets::toggle(
            p,
            "set-report-usage",
            self.cfg.report_usage,
            false,
            false,
            |this, on, cx| {
                let mut cfg = this.cfg.clone();
                cfg.report_usage = on;
                this.apply_config(cfg, cx);
            },
            cx,
        );
        let (cache_label, cache_empty) = match self.cache_usage {
            None => (i18n::t("settings.cacheCalculating"), true),
            Some(u) if u.total_bytes == 0 && u.file_count == 0 => {
                (trovepal_core::appdata::format_bytes(0), true)
            }
            Some(u) => (
                i18n::tf(
                    "settings.cacheStats",
                    &[
                        trovepal_core::appdata::format_bytes(u.total_bytes),
                        u.file_count.to_string(),
                    ],
                ),
                false,
            ),
        };
        let can_clear_cache = !self.cache_clearing && !cache_empty;
        self.settings_group(
            p,
            "folder",
            i18n::t("settings.secData"),
            v_flex()
                .w_full()
                .child(self.set_line(
                    p,
                    "usage-report",
                    i18n::t("settings.reportUsage"),
                    i18n::t("settings.reportUsageHint"),
                    report_usage.into_any_element(),
                ))
                .child(self.set_line(
                    p,
                    "userdata",
                    i18n::t("settings.userData"),
                    i18n::t("settings.userDataHint"),
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .child(dir_link)
                        .child(
                            widgets::button("open-user")
                                .small()
                                .icon("folder")
                                .label(i18n::t("settings.openUserData"))
                                .disabled(!has_dir)
                                .render(p)
                                .on_click(cx.listener({
                                    let dir = data_dir.clone();
                                    move |this, _, _, cx| this.open_path(dir.clone(), cx)
                                })),
                        )
                        .into_any_element(),
                ))
                .child(self.set_line(
                    p,
                    "app-cache",
                    i18n::t("settings.cache"),
                    i18n::t("settings.cacheHint"),
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .font_family(widgets::MONO_FONT)
                                .text_size(px(12.))
                                .text_color(if cache_empty { p.ink3 } else { p.ink2 })
                                .whitespace_nowrap()
                                .child(cache_label),
                        )
                        .child(
                            widgets::button("clear-cache")
                                .small()
                                .icon("trash")
                                .label(if self.cache_clearing {
                                    i18n::t("settings.clearingCache")
                                } else {
                                    i18n::t("settings.clearCache")
                                })
                                .busy(self.cache_clearing)
                                .disabled(!can_clear_cache)
                                .render(p)
                                .when(can_clear_cache, |el| {
                                    el.on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_cache_bg(cx);
                                    }))
                                }),
                        )
                        .into_any_element(),
                ))
                .child({
                    let dl_dir = trovepal_core::modcatalog::zip_downloads_dir();
                    let dl_usage = trovepal_core::appdata::cache_usage_in(&dl_dir);
                    let dl_empty = dl_usage.total_bytes == 0 && dl_usage.file_count == 0;
                    let dl_label = trovepal_core::appdata::format_bytes(dl_usage.total_bytes);
                    let dl_dir_str = dl_dir.to_string_lossy().to_string();
                    let can_clear_dl = !dl_empty && self.catalog.downloading.is_empty();
                    self.set_line(
                        p,
                        "app-downloads-data",
                        i18n::t("settings.downloadsData"),
                        i18n::t("settings.downloadsDataHint"),
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font_family(widgets::MONO_FONT)
                                    .text_size(px(12.))
                                    .text_color(if dl_empty { p.ink3 } else { p.ink2 })
                                    .whitespace_nowrap()
                                    .child(dl_label),
                            )
                            .child(
                                widgets::button("open-downloads-dir")
                                    .small()
                                    .icon("folder")
                                    .label(i18n::t("catalog.openZipDir"))
                                    .render(p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = std::fs::create_dir_all(&dl_dir_str);
                                        this.open_path(dl_dir_str.clone(), cx);
                                    })),
                            )
                            .child(
                                widgets::button("clear-downloads-data")
                                    .small()
                                    .icon("trash")
                                    .label(i18n::t("settings.clearDownloads"))
                                    .disabled(!can_clear_dl)
                                    .render(p)
                                    .when(can_clear_dl, |el| {
                                        let clear_dir = dl_dir.clone();
                                        el.on_click(cx.listener(move |this, _, _, cx| {
                                            let target_dir = clear_dir.clone();
                                            this.confirm = Some(crate::prompts::ConfirmAsk {
                                                title: i18n::t("settings.clearDownloadsTitle"),
                                                text: i18n::t("settings.clearDownloadsConfirm"),
                                                ok: i18n::t("settings.clearDownloads"),
                                                danger: true,
                                                on_ok: Box::new(move |this, cx| {
                                                    match trovepal_core::appdata::clear_cache_in(
                                                        &target_dir,
                                                    ) {
                                                        Ok(report) => {
                                                            this.catalog.saved_zips.clear();
                                                            this.catalog.downloads.retain(|r| {
                                                                matches!(
                                                                    r.status,
                                                                    crate::pages::catalog::DownloadStatus::Downloading
                                                                        | crate::pages::catalog::DownloadStatus::Importing
                                                                )
                                                            });
                                                            let freed = trovepal_core::appdata::format_bytes(
                                                                report.freed_bytes,
                                                            );
                                                            if report.failed_entries > 0 {
                                                                this.push_toast(
                                                                    i18n::tf(
                                                                        "settings.downloadsClearPartial",
                                                                        &[
                                                                            freed,
                                                                            report
                                                                                .failed_entries
                                                                                .to_string(),
                                                                        ],
                                                                    ),
                                                                    crate::overlay::Tone::Info,
                                                                    cx,
                                                                );
                                                            } else {
                                                                this.push_toast(
                                                                    i18n::tf(
                                                                        "settings.downloadsCleared",
                                                                        &[freed],
                                                                    ),
                                                                    crate::overlay::Tone::Success,
                                                                    cx,
                                                                );
                                                            }
                                                        }
                                                        Err(e) => {
                                                            this.push_toast(
                                                                e,
                                                                crate::overlay::Tone::Danger,
                                                                cx,
                                                            );
                                                        }
                                                    }
                                                    cx.notify();
                                                }),
                                            });
                                            cx.notify();
                                        }))
                                    }),
                            )
                            .into_any_element(),
                    )
                })
                .child(self.set_line(
                    p,
                    "log-file",
                    i18n::t("settings.logFile"),
                    format!("{}\n{}", i18n::t("settings.logFileHint"), log_value),
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            widgets::button("open-log")
                                .small()
                                .label(i18n::t("settings.openLog"))
                                .disabled(!has_log)
                                .render(p)
                                .when(has_log, |el| {
                                    el.on_click(cx.listener(|this, _, window, cx| {
                                        // 程序内查看，不拉起记事本/资源管理器。
                                        this.open_diag_log(window, cx);
                                    }))
                                }),
                        )
                        .child(
                            widgets::button("open-log-dir")
                                .small()
                                .label(i18n::t("settings.openLogDir"))
                                .render(p)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_path(log_dir.clone(), cx)
                                })),
                        )
                        .into_any_element(),
                )),
        )
    }

    // ---------------------------------------------------------------- 配置写盘

    fn save_paths(&mut self, cx: &mut Context<Self>) {
        let mut cfg = self.cfg.clone();
        cfg.custom_live = self.custom_live.read(cx).value().to_string();
        cfg.custom_pts = self.custom_pts.read(cx).value().to_string();
        self.apply_config(cfg, cx);
    }

    /// 自动获取:只认运行中的游戏目录,写完立刻刷新目标列表与输入框。
    fn auto_detect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut cfg = self.cfg.clone();
        let Some(dir) = gamedir::running_game_dir() else {
            self.push_toast(i18n::t("toast.detectNeedGame"), crate::overlay::Tone::Info, cx);
            return;
        };
        if dir.to_lowercase().contains("pts") {
            cfg.custom_pts = dir;
        } else {
            cfg.custom_live = dir;
        }
        match self.service.save_config(cfg.clone()) {
            Ok(_) => {
                self.cfg = cfg;
                self.targets = self.service.mod_targets();
                self.saved_at = Some(Instant::now());
                // 输入框同步(需要 window 写 InputState)
                let live = self.cfg.custom_live.clone();
                let pts = self.cfg.custom_pts.clone();
                let live_state = self.custom_live.clone();
                let pts_state = self.custom_pts.clone();
                live_state.update(cx, |s, cx| s.set_value(&live, window, cx));
                pts_state.update(cx, |s, cx| s.set_value(&pts, window, cx));
                let target = self.active_target();
                // 监听启动失败 → 拖入安装后列表不会自动刷新，必须留痕
                if let Err(e) = self.service.start_mods_watch(&target) {
                    trovepal_core::diag::error("watch", format!("start failed (settings): {e}"));
                }
                self.push_toast(
                    i18n::tf("toast.detectSaved", &[format!(
                        "Live:{} | PTS:{}",
                        self.cfg.custom_live, self.cfg.custom_pts
                    )]),
                    crate::overlay::Tone::Success,
                    cx,
                );
            }
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
        cx.notify();
    }

    pub(crate) fn apply_config(&mut self, cfg: config::Config, cx: &mut Context<Self>) {
        match self.service.save_config(cfg) {
            Ok(_) => {
                self.reload_config();
                self.autostart_blocked = self.service.autostart_blocked_by_system();
                self.reload_mods(cx);
                self.reload_game_facts(cx);
                self.saved_at = Some(Instant::now());
            }
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
        cx.notify();
    }

    fn repair_autostart(&mut self, cx: &mut Context<Self>) {
        match self.service.repair_autostart() {
            Ok(()) => {
                self.autostart_blocked = self.service.autostart_blocked_by_system();
                self.saved_at = Some(Instant::now());
                self.push_toast(
                    i18n::t("toast.autoStartRepaired"),
                    crate::overlay::Tone::Success,
                    cx,
                );
            }
            Err(e) => {
                self.autostart_blocked = self.service.autostart_blocked_by_system();
                self.push_toast(e, crate::overlay::Tone::Danger, cx);
            }
        }
        cx.notify();
    }

    /// 旧版 Go/Wails 残留目录卸载(确认后执行)。
    pub(crate) fn ask_uninstall_legacy_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        let title = i18n::t("settings.legacyTitle");
        let text = i18n::t("settings.legacyHint");
        let ok = i18n::t("settings.legacyUninstall");
        self.ask_confirm(
            title,
            text,
            ok,
            true,
            Box::new(move |this, cx| {
                this.spawn_action(cx, move |svc| {
                    svc.uninstall_legacy_install(&dir)?;
                    Ok(i18n::t("toast.legacyUninstalled"))
                });
            }),
            cx,
        );
    }
}
