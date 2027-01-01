//! 关于页。
//!
//! 对齐 mygo `page_about.go`：品牌卡（logo + tagline + 版本胶囊 + 官网/下载
//! 按钮 + 社交行）、应用自更新卡、开源许可卡（3 列网格，点名称打开项目页）。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::Input;
use gpui_kit::component::{
    ActiveTheme as _, Theme,
};
use gpui_kit::px;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use trovepal_core::{endpoints, i18n, service};

use crate::pages::t_or;
use crate::shell::{AppShell, AppUpdateState};
use crate::theme::Palette;
use crate::widgets::{self, BtnKind};

/// 社交链接（mygo socialURLs）。
const SOCIALS: [(&str, &str, &str, u32); 4] = [
    ("qq1", "about.qqGroup1", "qq", 0x12B7F5),
    ("qq2", "about.qqGroup2", "qq", 0x12B7F5),
    ("bilibili", "about.bilibili", "bilibili", 0x00AEEC),
    ("afdian", "about.afdian", "afdian", 0x946CE6),
];

const HOME_URL: &str = endpoints::FALLBACK;

/// 本版本(GPUI/Rust)实际依赖与致谢上游。
const LICENSES: [(&str, &str, &str); 10] = [
    ("gpui-kit", "Apache-2.0", "https://github.com/longbridge/gpui-kit"),
    ("reqwest", "MIT OR Apache-2.0", "https://crates.io/crates/reqwest"),
    ("sha2", "MIT OR Apache-2.0", "https://crates.io/crates/sha2"),
    ("minisign-verify", "MIT", "https://crates.io/crates/minisign-verify"),
    ("winreg", "MIT", "https://crates.io/crates/winreg"),
    ("windows-sys", "MIT OR Apache-2.0", "https://crates.io/crates/windows-sys"),
    ("zip", "MIT", "https://crates.io/crates/zip"),
    ("sevenz-rust", "MIT", "https://crates.io/crates/sevenz-rust"),
    ("image", "MIT", "https://crates.io/crates/image"),
    ("JPEXS (FFDec)", "LGPL-3.0", "https://github.com/jindrapetrik/jpexs-decompiler"),
];

impl AppShell {
    pub(crate) fn page_about(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let p = self.palette();

        let body = crate::shared_ui::page_scroll_frame(&p, "about-scroll")
            .track_scroll(&self.page_scroll)
            .child(crate::pages::stagger(
                "about",
                0,
                crate::pages::page_header(
                    &p,
                    i18n::t("about.title"),
                    i18n::t("about.subtitle"),
                    "about",
                ),
            ))
            .child(crate::pages::stagger("about", 1, div().child(self.notice(cx))))
            .child(v_flex().gap(px(12.))
                .child(crate::pages::stagger("about", 2, self.about_hero(&p, cx)))
                .child(crate::pages::stagger("about", 3, self.about_update(&p, &theme, window, cx)))
                .child(crate::pages::stagger("about", 4, self.about_licenses(&p, cx)))
            );
        div()
            .relative()
            .size_full()
            .child(body)
            .child(crate::pages::page_scrollbar(&self.page_scroll, "about-sb"))
    }

    /// 品牌卡（复用 `views::about::brand_card`）。
    fn about_hero(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let actions = vec![
            widgets::button("open-home")
                .small()
                .primary()
                .icon("globe")
                .label(i18n::t("about.homepage"))
                .render(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    let home = endpoints::normalize(HOME_URL);
                    if home.is_empty() {
                        this.push_toast(
                            endpoints::not_configured_err(),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                        return;
                    }
                    if let Err(e) = this.service.open_external(&home) {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }))
                .into_any_element(),
            widgets::button("open-release")
                .small()
                .icon("download")
                .label(i18n::t("about.downloadPage"))
                .render(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    let base = endpoints::normalize(endpoints::FALLBACK);
                    if base.is_empty() {
                        this.push_toast(
                            endpoints::not_configured_err(),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                        return;
                    }
                    let download_url = format!("{base}/app");
                    if let Err(e) = this.service.open_external(&download_url) {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }))
                .into_any_element(),
            widgets::button("open-github-repo")
                .small()
                .icon("github")
                .label(i18n::t("about.githubRepo"))
                .render(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Err(e) = this
                        .service
                        .open_external(trovepal_core::selfupdate::GITHUB_REPO_URL)
                    {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }))
                .into_any_element(),
            widgets::button("open-feedback")
                .small()
                .kind(BtnKind::Quiet)
                .icon("infoCircle")
                .label(i18n::t("nav.feedback"))
                .render(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.switch_page(crate::shell::Page::Feedback, cx);
                }))
                .into_any_element(),
        ];
        let socials = SOCIALS
            .into_iter()
            .map(|(id, label_key, icon, color)| {
                let url = match id {
                    "qq1" => "https://qm.qq.com/q/WuETwQQhUe",
                    "qq2" => "https://qm.qq.com/q/NwosFjwrQG",
                    "bilibili" => "https://space.bilibili.com/30502769",
                    _ => "https://afdian.com/a/LiuLianF",
                };
                let label = i18n::t(label_key);
                crate::views::about::social_pill(
                    p,
                    crate::views::about::SocialItem {
                        id,
                        label: &label,
                        icon,
                        color,
                    },
                    true,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Err(e) = this.service.open_external(url) {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }))
                .into_any_element()
            })
            .collect();
        crate::views::about::brand_card(
            p,
            format!("v{}", service::APP_VERSION),
            i18n::t("about.tagline"),
            actions,
            socials,
        )
    }

    /// 应用自更新卡（复用 `views::about::update_card`）。
    fn about_update(
        &self,
        p: &Palette,
        _theme: &Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let (line, tone_color) = match &self.app_update_state {
            AppUpdateState::Idle => (i18n::t("about.suIdleHint"), p.ink3),
            AppUpdateState::Checking => (i18n::t("about.suChecking"), p.sky),
            AppUpdateState::Ready => match self.app_update.as_ref() {
                Some(u) => {
                    let base = i18n::tf("about.suReleased", std::slice::from_ref(&u.version));
                    let label = match u.source {
                        trovepal_core::selfupdate::UpdateSource::GitHub => {
                            format!("{base} · GitHub")
                        }
                        trovepal_core::selfupdate::UpdateSource::Server => base,
                    };
                    (label, p.good)
                }
                None => (i18n::t("about.suIdleHint"), p.ink3),
            },
            AppUpdateState::Installing => {
                let pr = trovepal_core::selfupdate::install_progress();
                let line = if pr.done > 0 {
                    format!("{} · {}", i18n::t("about.suInstalling"), pr.label())
                } else {
                    i18n::t("about.suInstalling")
                };
                (line, p.warn)
            }
            AppUpdateState::Failed(e) => (format!("{}: {e}", i18n::t("about.suFailed")), p.bad),
        };
        let busy = matches!(
            self.app_update_state,
            AppUpdateState::Checking | AppUpdateState::Installing
        );
        let ready = matches!(self.app_update_state, AppUpdateState::Ready);
        let has_new = self.app_update.is_some();
        let new_version = self
            .app_update
            .as_ref()
            .map(|u| u.version.clone())
            .unwrap_or_default();

        let actions = h_flex()
            .flex_none()
            .gap(px(7.))
            .child(
                widgets::button("su-check")
                    .small()
                    .icon("upload")
                    .label(if busy {
                        i18n::t("about.suChecking")
                    } else {
                        t_or("about.suCheck", "检查应用更新")
                    })
                    .busy(busy)
                    .disabled(busy)
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.check_app_update(cx))),
            )
            .when(
                self.app_update
                    .as_ref()
                    .is_some_and(|u| !u.notes.trim().is_empty()),
                |el| {
                    el.child(
                        widgets::button("su-notes")
                            .small()
                            .quiet()
                            .icon("infoCircle")
                            .label(i18n::t("about.suViewNotes"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(u) = this.app_update.as_ref() {
                                    let forced = matches!(
                                        u.mode,
                                        trovepal_core::selfupdate::UpdateMode::Forced
                                    );
                                    this.update_ask = Some(crate::prompts::UpdateAsk {
                                        version: u.version.clone(),
                                        notes: u.notes.clone(),
                                        forced,
                                    });
                                    cx.notify();
                                }
                            })),
                    )
                },
            )
            .when(ready, |el| {
                el.child(
                    widgets::button("su-install")
                        .small()
                        .primary()
                        .icon("download")
                        .label(i18n::tf("about.suDownloadBtn", &[new_version]))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.install_app_update(cx))),
                )
            })
            .when(has_new && !ready && !busy, |el| {
                el.child(
                    widgets::button("su-download")
                        .small()
                        .primary()
                        .icon("download")
                        .label(match self.app_update.as_ref() {
                            Some(u) => i18n::tf("about.suDownloadBtn", std::slice::from_ref(&u.version)),
                            None => i18n::t("about.suDownloadBtnNoVer"),
                        })
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.install_app_update(cx))),
                )
            });

        let cur_channel =
            trovepal_core::selfupdate::UpdateChannel::parse(&self.cfg.update_channel);
        let chips = [
            (
                trovepal_core::selfupdate::UpdateChannel::Auto,
                i18n::t("about.updateChannelAuto"),
            ),
            (
                trovepal_core::selfupdate::UpdateChannel::Server,
                i18n::t("about.updateChannelServer"),
            ),
            (
                trovepal_core::selfupdate::UpdateChannel::GitHub,
                i18n::t("about.updateChannelGitHub"),
            ),
        ]
        .into_iter()
        .map(|(ch, label)| {
            let active = cur_channel == ch;
            crate::views::about::channel_chip(
                p,
                format!("upd-ch-{}", ch.as_str()),
                label,
                active,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let next = ch.as_str().to_string();
                if this.cfg.update_channel == next {
                    return;
                }
                this.cfg.update_channel = next;
                if let Err(e) = this.service.save_config(this.cfg.clone()) {
                    this.push_toast(e, crate::overlay::Tone::Danger, cx);
                }
                cx.notify();
            }))
            .into_any_element()
        })
        .collect();
        let ch_row = crate::views::about::channel_row(
            p,
            i18n::t("about.updateChannel"),
            chips,
            div()
                .id("upd-ch-gh-link")
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(p.ink3)
                .hover(|s| s.text_color(p.accent_text).underline())
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Err(e) = this
                        .service
                        .open_external(trovepal_core::selfupdate::GITHUB_RELEASES_URL)
                    {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }))
                .child("GitHub Releases ↗")
                .into_any_element(),
        );
        let show_mirror =
            cur_channel != trovepal_core::selfupdate::UpdateChannel::Server;
        let ch_section = v_flex()
            .w_full()
            .gap(px(8.))
            .child(ch_row)
            .when(show_mirror, |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink3)
                                .whitespace_nowrap()
                                .child(i18n::t("about.githubProxy")),
                        )
                        .child(
                            div().flex_1().min_w_0().child(widgets::input_shell(
                                p,
                                widgets::input_focused(
                                    self.github_proxy_input.clone(),
                                    cx,
                                    window,
                                ),
                                Input::new(&self.github_proxy_input).focus_bordered(false),
                            )),
                        )
                        .child(
                            widgets::button("upd-gh-proxy-save")
                                .small()
                                .label(i18n::t("common.save"))
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_github_proxy(cx);
                                })),
                        ),
                )
            });
        let progress_pct = if matches!(self.app_update_state, AppUpdateState::Installing) {
            let pr = trovepal_core::selfupdate::install_progress();
            Some(if pr.total.is_some_and(|t| t > 0) && pr.done > 0 {
                pr.pct()
            } else {
                -1.0
            })
        } else {
            None
        };
        crate::views::about::update_card(
            p,
            i18n::t("about.updateTitle"),
            line,
            tone_color,
            actions,
            ch_section,
            progress_pct,
        )
    }

    /// 开源许可卡（复用 `views::about::licenses_card`）。
    fn about_licenses(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let mut grid = v_flex().w_full().mt(px(12.)).gap(px(4.));
        for chunk in LICENSES.chunks(3) {
            let mut line = h_flex().w_full().gap(px(12.));
            for (name, license, url) in chunk {
                let (row, name_el) = crate::views::about::license_cell(
                    p,
                    crate::views::about::LicenseItem { name, license },
                    true,
                );
                line = line.child(
                    row.child(name_el.on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(e) = this.service.open_external(url) {
                            this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        }
                    })))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(*license),
                    ),
                );
            }
            grid = grid.child(line);
        }
        crate::views::about::licenses_card(
            p,
            i18n::t("about.licenseTitle"),
            i18n::t("about.licenseSub"),
            i18n::t("about.licenseDesc"),
            grid,
            i18n::t("about.licenseFoot"),
            i18n::t("about.privacyNote"),
        )
    }
}
