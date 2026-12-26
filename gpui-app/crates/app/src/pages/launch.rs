//! 启动与网络加速页：Glyph 启动/加速启动 + hosts 加速控制 + 当前目标。
//!
//! 这些内容从「汉化更新」主页和设置页的「网络加速」tab 移出，独立成侧栏页。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Div, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, Window, div, px,
};
use trovepal_core::i18n;

use crate::shell::{AppShell, CaptchaUi, Page, SettingsTab};
use crate::theme::Palette;
use crate::widgets;

impl AppShell {
    pub(crate) fn page_launch(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();

        let body = crate::shared_ui::page_scroll_frame(&p, "launch-scroll")
            .track_scroll(&self.page_scroll)
            .child(crate::pages::stagger(
                "launch",
                0,
                crate::pages::page_header_with_actions(
                    &p,
                    i18n::t("launch.title"),
                    i18n::t("launch.subtitle"),
                    "launch",
                    Some(
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                widgets::button("launch-install-settings")
                                    .small()
                                    .icon("folder")
                                    .label(i18n::t("launch.installSettings"))
                                    .render(&p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings_tab = SettingsTab::Install;
                                        this.switch_page(Page::Settings, cx);
                                    })),
                            )
                            .child(
                                widgets::button("launch-accel-settings")
                                    .small()
                                    .icon("gear")
                                    .label(i18n::t("launch.accelSettings"))
                                    .tip(i18n::t("launch.accelSettingsTip"))
                                    .render(&p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings_tab = SettingsTab::Accel;
                                        this.switch_page(Page::Settings, cx);
                                    })),
                            )
                            .into_any_element(),
                    ),
                ),
            ))
            .child(crate::pages::stagger(
                "launch",
                1,
                div().child(self.notice(cx)),
            ))
            .child(crate::pages::stagger(
                "launch",
                2,
                v_flex()
                    .gap(px(12.))
                    .child(self.launch_card(&p, cx))
                    .child(self.service_card(&p, cx))
                    .child(self.accounts_card(&p, cx)),
            ))
            .child(div().h(px(8.)));
        div()
            .relative()
            .size_full()
            .child(body)
            .child(crate::pages::page_scrollbar(&self.page_scroll, "launch-sb"))
    }

    /// 账号注册与玩家社区入口（浏览器打开）。
    fn accounts_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let mut row = h_flex().w_full().gap(px(8.)).flex_wrap();
        for (id, key, url) in [
            (
                "acc-glyph",
                "launch.accountGlyph",
                "https://glyph.trionworlds.com/account/reg/account-registration-flow.action",
            ),
            (
                "acc-trove",
                "launch.accountTrove",
                "https://trovegame.com/playforfree/",
            ),
            (
                "acc-trovesaurus",
                "launch.trovesaurus",
                "https://trovesaurus.com/login",
            ),
        ] {
            row = row.child(
                widgets::button(id)
                    .small()
                    .icon("external")
                    .label(i18n::t(key))
                    .render(p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(e) = this.service.open_external(url) {
                            this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        }
                    })),
            );
        }
        // 验证码反代没开时，注册页的谷歌验证码可能加载不出来，提前提醒。
        let captcha_warn = (!self.captcha_ui.is_on()).then(|| {
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_center()
                .child(widgets::icon("warn", false, 13.).text_color(p.warn))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(p.warn)
                        .child(i18n::t("launch.accountsCaptchaHint")),
                )
        });
        self.settings_group(
            p,
            "accounts",
            i18n::t("launch.accountsTitle"),
            v_flex()
                .w_full()
                .gap(px(10.))
                .py(px(8.))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p.ink3)
                        .child(i18n::t("launch.accountsHint")),
                )
                .child(row)
                .when_some(captcha_warn, |el, warn| el.child(warn)),
        )
    }

    /// 网站 Google reCAPTCHA 加速：本地 CA + 127.0.0.1:443 反代。
    pub(crate) fn settings_captcha(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let (on, starting, status, error) = match &self.captcha_ui {
            CaptchaUi::Stopped => (false, false, i18n::t("launch.captchaOff"), None),
            CaptchaUi::Starting => (true, true, i18n::t("launch.captchaStarting"), None),
            CaptchaUi::Running(up) => {
                let status = if up.is_empty() {
                    i18n::t("launch.captchaOn")
                } else {
                    i18n::tf("launch.captchaOnNode", &[up.clone()])
                };
                (true, false, status, None)
            }
            CaptchaUi::Error(e) => (
                false,
                false,
                i18n::t("launch.captchaStopped"),
                Some(e.clone()),
            ),
        };

        let cert_status = if self.captcha_cert_installed {
            i18n::tf(
                "launch.captchaCertInstalled",
                &[trovepal_core::captcha_proxy::CA_NOT_AFTER.to_string()],
            )
        } else {
            i18n::t("launch.captchaCertMissing")
        };
        let cert_actions = h_flex()
            .gap(px(8.))
            .when(!on, |el| {
                let el = el.child(
                    widgets::button("captcha-cert-reset")
                        .small()
                        .icon("refresh")
                        .label(i18n::t("launch.captchaCertReset"))
                        .tip(i18n::t("launch.captchaCertResetTip"))
                        .disabled(self.captcha_busy || starting)
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.captcha_reset_cert_bg(cx))),
                );
                if self.captcha_cert_installed {
                    el.child(
                        widgets::button("captcha-cert-uninstall")
                            .small()
                            .danger()
                            .icon("trash")
                            .label(i18n::t("launch.captchaCertUninstall"))
                            .tip(i18n::t("launch.captchaCertUninstallTip"))
                            .disabled(self.captcha_busy || starting)
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.captcha_uninstall_cert_bg(cx))),
                    )
                } else {
                    el
                }
            })
            .into_any_element();

        let needs_cleanup = !on && (self.captcha_residual || error.is_some());
        let status_actions = h_flex()
            .gap(px(8.))
            .when(needs_cleanup, |el| {
                el.child(
                    widgets::button("captcha-cleanup")
                        .small()
                        .quiet()
                        .icon("trash")
                        .label(i18n::t("launch.captchaCleanup"))
                        .tip(i18n::t("launch.captchaCleanupTip"))
                        .busy(self.captcha_busy)
                        .disabled(self.captcha_busy || starting)
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| this.captcha_cleanup_bg(cx))),
                )
            })
            .into_any_element();

        self.settings_group(
            p,
            "link",
            i18n::t("launch.captchaSec"),
            v_flex()
                .w_full()
                .child(self.set_line(
                    p,
                    "captcha-status",
                    i18n::t("launch.captchaStatus"),
                    status,
                    status_actions,
                ))
                .child(self.set_line(
                    p,
                    "captcha-cert",
                    i18n::t("launch.captchaCert"),
                    cert_status,
                    cert_actions,
                ))
                .when(error.is_some(), |el| {
                    el.child(
                        div()
                            .px(px(2.))
                            .pb_2()
                            .text_size(px(11.5))
                            .text_color(p.bad_text)
                            .max_w(px(680.))
                            .child(error.unwrap_or_default()),
                    )
                }),
        )
    }
}
