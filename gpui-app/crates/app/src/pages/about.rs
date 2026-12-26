//! 关于页。
//!
//! 对齐 mygo `page_about.go`：品牌卡（logo + tagline + 版本胶囊 + 官网/下载
//! 按钮 + 社交行）、应用自更新卡、开源许可卡（3 列网格，点名称打开项目页）。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{
    ActiveTheme as _, Theme,
};
use gpui_kit::px;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div,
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
    pub(crate) fn page_about(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                .child(crate::pages::stagger("about", 3, self.about_update(&p, &theme, cx)))
                .child(crate::pages::stagger("about", 4, self.about_licenses(&p, cx)))
            );
        div()
            .relative()
            .size_full()
            .child(body)
            .child(crate::pages::page_scrollbar(&self.page_scroll, "about-sb"))
    }

    /// 品牌卡（Monolith 扁平风格：版本胶囊内联到标题旁，去除死分支装饰）。
    fn about_hero(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let card = crate::shared_ui::panel(p, 20., 4.)
            .py(px(18.))
            .px(px(20.))
            .overflow_hidden()
            .relative()
            .child(
                div()
                    .absolute()
                    .top(px(12.))
                    .right(px(16.))
                    .child(widgets::icon("spark", true, 30.).text_color(p.accent.opacity(0.08))),
            );
        let logo = gpui_kit::img("brand.png").size(px(44.)).flex_none();
        let ver_pill = h_flex()
            .items_center()
            .gap(px(4.))
            .h(px(20.))
            .px(px(7.))
            .rounded(px(5.))
            .border_1()
            .border_color(p.accent.opacity(0.32))
            .bg(p.accent_soft)
            .child(
                div()
                    .font_family(widgets::MONO_FONT)
                    .text_size(px(11.))
                    .font_weight(widgets::W650)
                    .text_color(p.accent_text)
                    .child(format!("v{}", service::APP_VERSION)),
            );
        card.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(14.))
                .child(logo)
                .child(
                    v_flex()
                        .gap(px(3.))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .font_family(widgets::DISPLAY_FONT)
                                        .text_size(px(18.))
                                        .font_weight(widgets::W650)
                                        .text_color(p.ink)
                                        .child("TrovePal Tools"),
                                )
                                .child(ver_pill),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.ink3)
                                .child(i18n::t("about.tagline")),
                        ),
                ),
        )
        .child(
            h_flex()
                .gap(px(7.))
                .mt(px(14.))
                .child(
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
                        })),
                )
                .child(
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
                        })),
                )
                .child(
                    widgets::button("open-github-repo")
                        .small()
                        .kind(BtnKind::Quiet)
                        .icon("external")
                        .label(i18n::t("about.githubRepo"))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Err(e) = this
                                .service
                                .open_external(trovepal_core::selfupdate::GITHUB_REPO_URL)
                            {
                                this.push_toast(e, crate::overlay::Tone::Danger, cx);
                            }
                        })),
                )
                .child(
                    widgets::button("open-feedback")
                        .small()
                        .kind(BtnKind::Quiet)
                        .icon("infoCircle")
                        .label(i18n::t("nav.feedback"))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.switch_page(crate::shell::Page::Feedback, cx);
                        })),
                ),
        )
        .child({
            let mut row = h_flex()
                .gap(px(7.))
                .mt(px(14.))
                .pt(px(12.))
                .border_t_1()
                .border_color(p.line)
                .flex_wrap();
            for (id, label_key, icon, color) in SOCIALS {
                let url = match id {
                    "qq1" => "https://qm.qq.com/q/WuETwQQhUe",
                    "qq2" => "https://qm.qq.com/q/NwosFjwrQG",
                    "bilibili" => "https://space.bilibili.com/30502769",
                    _ => "https://afdian.com/a/LiuLianF",
                };
                row = row.child(
                    div()
                        .id(SharedString::from(format!("social-{id}")))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(28.))
                        .px(px(10.))
                        .rounded(p.radius_sm())
                        .bg(p.bg)
                        .border_1()
                        .border_color(p.line)
                        .cursor_pointer()
                        .text_color(p.ink2)
                        .hover(move |s| s.bg(p.hover).border_color(p.line2).text_color(p.ink))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(e) = this.service.open_external(url) {
                                this.push_toast(e, crate::overlay::Tone::Danger, cx);
                            }
                        }))
                        .child(
                            widgets::icon(icon, false, 15.).text_color(gpui_kit::rgb(color)),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .child(i18n::t(label_key)),
                        )
                        .child(
                            widgets::icon("external", false, 10.).text_color(p.ink3),
                        ),
                );
            }
            row
        })
    }

    /// 应用自更新卡（Monolith 紧凑横排布局）。
    fn about_update(&self, p: &Palette, _theme: &Theme, cx: &mut Context<Self>) -> Div {
        let card = crate::shared_ui::panel(p, 16., 3.)
            .py(px(14.))
            .px(px(16.))
            .relative()
            .overflow_hidden();

        // 状态行 + 左缘色条(refined)
        let (line, tone_color) = match &self.app_update_state {
            AppUpdateState::Idle => (i18n::t("about.suIdleHint"), p.ink3),
            AppUpdateState::Checking => (i18n::t("about.suChecking"), p.sky),
            AppUpdateState::Ready => match self.app_update.as_ref() {
                Some(u) => {
                    let base = i18n::tf("about.suReleased", &[u.version.clone()]);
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
                // 自更新下载中：显示「正在下载更新 · 12.3 MB / 45.6 MB」
                let pr = trovepal_core::selfupdate::install_progress();
                let line = if pr.done > 0 {
                    format!("{} · {}", i18n::t("about.suInstalling"), pr.label())
                } else {
                    i18n::t("about.suInstalling")
                };
                (line, p.warn)
            }
            AppUpdateState::Failed(e) => (
                format!("{}: {e}", i18n::t("about.suFailed")),
                p.bad,
            ),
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

        let mut card = card.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(2.))
                .bg(tone_color.opacity(0.85)),
        );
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
            .when(ready, |el| {
                el.child(
                    widgets::button("su-install")
                        .small()
                        .primary()
                        .icon("download")
                        .label(i18n::tf("about.suDownloadBtn", &[new_version]))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.install_app_update(cx)
                        })),
                )
            })
            .when(has_new && !ready && !busy, |el| {
                el.child(
                    widgets::button("su-download")
                        .small()
                        .primary()
                        .icon("download")
                        .label(match self.app_update.as_ref() {
                            Some(u) => {
                                i18n::tf("about.suDownloadBtn", &[u.version.clone()])
                            }
                            None => i18n::t("about.suDownloadBtnNoVer"),
                        })
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.install_app_update(cx)
                        })),
                )
            });
        card = card.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(widgets::W650)
                                .text_color(p.ink)
                                .child(i18n::t("about.updateTitle")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(tone_color)
                                .child(line),
                        ),
                )
                .child(actions),
        );

        // 更新渠道切换：自动（优先 GitHub 国内加速，失败回落官方域名）/ 官方 / GitHub
        let cur_channel =
            trovepal_core::selfupdate::UpdateChannel::parse(&self.cfg.update_channel);
        let mut ch_row = h_flex()
            .mt(px(10.))
            .pt(px(10.))
            .border_t_1()
            .border_color(p.line)
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .mr(px(2.))
                    .child(i18n::t("about.updateChannel")),
            );
        for (ch, label) in [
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
        ] {
            let active = cur_channel == ch;
            ch_row = ch_row.child(
                div()
                    .id(SharedString::from(format!("upd-ch-{}", ch.as_str())))
                    .cursor_pointer()
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(5.))
                    .text_size(px(11.))
                    .border_1()
                    .border_color(if active {
                        p.accent.opacity(0.5)
                    } else {
                        p.line
                    })
                    .bg(if active { p.accent_soft } else { p.bg })
                    .text_color(if active { p.accent_text } else { p.ink2 })
                    .hover(move |s| {
                        if active {
                            s
                        } else {
                            s.bg(p.hover).border_color(p.line2).text_color(p.ink)
                        }
                    })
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
                    .child(label),
            );
        }
        ch_row = ch_row.child(div().flex_1()).child(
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
                .child("GitHub Releases ↗"),
        );
        card = card.child(ch_row);

        // 下载中显示真实百分比（总长未知时退回不定态进度条）
        if matches!(self.app_update_state, AppUpdateState::Installing) {
            let pr = trovepal_core::selfupdate::install_progress();
            let pct = if pr.total.is_some_and(|t| t > 0) && pr.done > 0 {
                pr.pct()
            } else {
                -1.0
            };
            card = card.child(widgets::progress(p, pct).mt(px(10.)));
        }
        card
    }

    /// 开源许可卡(mygo aboutLicense:9 项 3 列网格)。
    fn about_licenses(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let card = crate::shared_ui::panel(p, 20., 4.).py(px(12. )).px(px(14.));
        card.child(
            div()
                .text_size(px(14.5))
                .font_weight(widgets::W650)
                .text_color(p.ink)
                .child(i18n::t("about.licenseTitle")),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(p.ink3)
                .mt(px(2.))
                .child(i18n::t("about.licenseSub")),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.ink2)
                .mt(px(6.))
                .child(i18n::t("about.licenseDesc")),
        )
        .child({
            // 3 列网格（等分：每格 flex_1，列间距与行距统一 12/4）
            let mut grid = v_flex().w_full().mt(px(12.)).gap(px(4.));
            for chunk in LICENSES.chunks(3) {
                let mut line = h_flex().w_full().gap(px(12.));
                for (name, license, url) in chunk {
                    line = line.child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(6.))
                            .py(px(4.))
                            .child(
                                div()
                                    .id(SharedString::from(format!("lic-{name}")))
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .font_weight(widgets::W600)
                                    .text_color(p.accent_text)
                                    .whitespace_nowrap()
                                    .hover(|s| s.underline())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Err(e) = this.service.open_external(url) {
                                            this.push_toast(e, crate::overlay::Tone::Danger, cx);
                                        }
                                    }))
                                    .child(*name),
                            )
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
            grid
        })
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.ink3)
                .mt(px(10.))
                .child(i18n::t("about.licenseFoot")),
        )
        // 匿名使用统计的告知（开关在「设置 → 数据」，见 trovepal_core::usage）
        .child(
            div()
                .text_size(px(11.))
                .text_color(p.ink3)
                .mt(px(6.))
                .child(i18n::t("about.privacyNote")),
        )
    }
}
