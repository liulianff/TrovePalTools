//! 启动与网络加速页：Glyph 启动/加速启动 + hosts 加速控制 + 当前目标。
//!
//! 这些内容从「汉化更新」主页和设置页的「网络加速」tab 移出，独立成侧栏页。

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    ClipboardItem, Context, Div, IntoElement, ParentElement as _, StatefulInteractiveElement as _,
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
                    .child(self.launch_diag_card(&p, cx))
                    .child(self.accounts_card(&p, cx)),
            ))
            .child(div().h(px(8.)));
        div()
            .relative()
            .size_full()
            .child(body)
            .child(crate::pages::page_scrollbar(&self.page_scroll, "launch-sb"))
    }

    /// 启动与反作弊（XIGNCODE3）一键自检卡片（无需安装 Procmon64.exe）。
    fn launch_diag_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        use trovepal_core::launch_diag::LaunchCheckStatus;

        let report = self.launch_diag_report.as_ref();
        let etw = self.launch_etw_result.as_ref();
        let verify = self.launch_verify_result.as_ref();
        let copy_parts: Vec<String> = [
            report.map(|r| r.to_report_text()),
            etw.map(|e| e.to_report_text()),
            verify.map(|v| v.to_report_text()),
        ]
        .into_iter()
        .flatten()
        .collect();
        let copy_text = (!copy_parts.is_empty()).then(|| copy_parts.join("\n"));
        let has_any = copy_text.is_some();
        let header_actions = h_flex()
            .items_center()
            .gap(px(6.))
            .child(if self.launch_etw_busy {
                widgets::button("launch-etw-stop")
                    .small()
                    .danger()
                    .icon("trash")
                    .label(i18n::t("launch.diag.stopCapture"))
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.launch_etw_stop(cx)))
            } else {
                widgets::button("launch-etw-run")
                    .small()
                    .icon("spark")
                    .label(i18n::t("launch.diag.runCapture"))
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.launch_etw_capture_bg(cx)))
            })
            .child(
                widgets::button("launch-diag-run")
                    .small()
                    .primary()
                    .icon("refresh")
                    .label(i18n::t(if self.launch_diag_busy {
                        "launch.diag.running"
                    } else if report.is_some() {
                        "launch.diag.recheck"
                    } else {
                        "launch.diag.check"
                    }))
                    .busy(self.launch_diag_busy)
                    .disabled(self.launch_diag_busy)
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| this.launch_diag_run_bg(cx))),
            )
            .when_some(copy_text, |el, txt| {
                el.child(widgets::icon_button(
                    p,
                    "launch-diag-copy",
                    "copy",
                    i18n::t("launch.diag.copyAll"),
                    false,
                    move |this, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(txt.clone()));
                        this.push_toast(
                            i18n::t("launch.diag.copiedAll"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    },
                    cx,
                ))
            })
            .when(has_any && !self.launch_etw_busy && !self.launch_diag_busy, |el| {
                el.child(widgets::icon_button(
                    p,
                    "launch-diag-clear",
                    "trash",
                    i18n::t("launch.diag.clear"),
                    false,
                    |this, _, cx| this.launch_diag_clear(cx),
                    cx,
                ))
            });

        let mut body = v_flex()
            .w_full()
            .gap(px(8.))
            .py(px(8.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(i18n::t("launch.diag.intro")),
                    )
                    .child(header_actions),
            )
            .child(
                div()
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if self.launch_etw_busy { p.sky } else { p.line })
                    .bg(if self.launch_etw_busy {
                        p.sky.opacity(0.08)
                    } else {
                        p.panel2
                    })
                    .text_size(px(11.))
                    .text_color(if self.launch_etw_busy { p.sky } else { p.ink3 })
                    .child(i18n::t(if self.launch_etw_busy {
                        "launch.diag.capturing"
                    } else {
                        "launch.diag.steps"
                    })),
            );

        if let Some(msg) = self.launch_driver_reboot_notice.clone() {
            body = body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.warn.opacity(0.45))
                    .bg(p.warn.opacity(0.10))
                    .child(widgets::icon("warn", false, 13.).text_color(p.warn))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .font_weight(widgets::W600)
                            .text_color(p.warn)
                            .child(msg),
                    )
                    .child(
                        widgets::button("launch-driver-reboot-dismiss")
                            .small()
                            .quiet()
                            .label(i18n::t("launch.diag.driver.rebootDismiss"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.launch_driver_reboot_notice = None;
                                cx.notify();
                            })),
                    ),
            );
        }

        if !self.launch_driver_backups.is_empty() {
            let backup_count = self.launch_driver_backups.len();
            let driver_busy = self.launch_driver_busy;
            let mut banner = v_flex()
                .w_full()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(p.warn.opacity(0.4))
                .bg(p.warn.opacity(0.08))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(widgets::icon("warn", false, 13.).text_color(p.warn))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .font_weight(widgets::W600)
                                .text_color(p.warn)
                                .child(i18n::tf(
                                    "launch.diag.driver.backupTitle",
                                    &[backup_count.to_string()],
                                )),
                        )
                        .child(
                            widgets::button("launch-driver-open-backup")
                                .small()
                                .quiet()
                                .icon("folder")
                                .label(i18n::t("launch.diag.driver.openBackup"))
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_driver_backup_dir(cx)
                                })),
                        )
                        .when(backup_count > 1, |row| {
                            row.child(
                                widgets::button("launch-driver-restore-all")
                                    .small()
                                    .icon("refresh")
                                    .label(i18n::t(if driver_busy {
                                        "launch.diag.driver.restoring"
                                    } else {
                                        "launch.diag.driver.restoreAll"
                                    }))
                                    .busy(driver_busy)
                                    .disabled(driver_busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ask_restore_conflict_drivers(Vec::new(), cx)
                                    })),
                            )
                        }),
                );

            for (idx, entry) in self.launch_driver_backups.iter().enumerate() {
                let name = entry.name.clone();
                let label = trovepal_core::launch_diag::canonical_conflict_driver(&entry.name)
                    .map(|s| s.label())
                    .unwrap_or_else(|| entry.label.clone());
                let name_label = i18n::tf("launch.diag.driver.nameLabel", &[name.clone(), label]);
                let start_label =
                    trovepal_core::launch_diag::start_type_label(entry.original_start);
                banner = banner.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .pl(px(20.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.))
                                .text_color(p.ink2)
                                .child(format!(
                                    "{name_label} · {}",
                                    i18n::tf("launch.diag.driver.origStart", &[start_label])
                                )),
                        )
                        .child(
                            widgets::button(("launch-driver-restore-one", idx))
                                .small()
                                .icon("refresh")
                                .label(i18n::t("launch.diag.driver.restoreOne"))
                                .disabled(driver_busy)
                                .render(p)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ask_restore_conflict_drivers(vec![name.clone()], cx)
                                })),
                        ),
                );
            }
            body = body.child(banner);
        }

        if let Some(rep) = report {
            let mut list = v_flex().w_full().gap(px(6.));
            for item in &rep.items {
                let (badge_bg, badge_fg) = match item.status {
                    LaunchCheckStatus::Ok => (p.good.opacity(0.12), p.good),
                    LaunchCheckStatus::Warn => (p.warn.opacity(0.12), p.warn),
                    LaunchCheckStatus::Fail => (p.bad.opacity(0.12), p.bad_text),
                    LaunchCheckStatus::Info => (p.panel2, p.ink3),
                };
                list = list.child(
                    v_flex()
                        .w_full()
                        .gap(px(2.))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel2)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(badge_bg)
                                        .text_size(px(10.))
                                        .font_weight(widgets::W600)
                                        .text_color(badge_fg)
                                        .child(item.status.tag()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .font_weight(widgets::W600)
                                        .text_color(p.ink2)
                                        .child(item.title.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.5))
                                        .text_color(p.ink3)
                                        .child(item.detail.clone()),
                                ),
                        )
                        .when_some(item.hint.clone(), |el, hint| {
                            el.child(
                                div()
                                    .pl(px(4.))
                                    .text_size(px(11.))
                                    .text_color(if item.status == LaunchCheckStatus::Fail {
                                        p.bad_text
                                    } else {
                                        p.warn
                                    })
                                    .child(i18n::tf("launch.diag.hint", &[hint])),
                            )
                        })
                        .when(
                            item.id == "conflict_drivers" && !rep.conflict_drivers.is_empty(),
                            |el| {
                                let driver_busy = self.launch_driver_busy;
                                let all_names: Vec<String> = rep
                                    .conflict_drivers
                                    .iter()
                                    .map(|d| d.name.clone())
                                    .collect();
                                let mut panel = v_flex()
                                    .w_full()
                                    .mt(px(4.))
                                    .pt(px(6.))
                                    .gap(px(5.))
                                    .border_t_1()
                                    .border_color(p.line);
                                for (idx, drv) in rep.conflict_drivers.iter().enumerate() {
                                    let name = drv.name.clone();
                                    let start_text = drv
                                        .start_type
                                        .map(|s| {
                                            format!(
                                                " · {}",
                                                i18n::tf(
                                                    "launch.diag.driver.curStart",
                                                    &[trovepal_core::launch_diag::start_type_label(
                                                        s
                                                    )],
                                                )
                                            )
                                        })
                                        .unwrap_or_default();
                                    let name_label = i18n::tf(
                                        "launch.diag.driver.nameLabel",
                                        &[drv.name.clone(), drv.label.clone()],
                                    );
                                    panel = panel.child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .gap(px(8.))
                                            .pl(px(4.))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_size(px(11.))
                                                    .text_color(p.ink2)
                                                    .child(format!("{name_label}{start_text}")),
                                            )
                                            .child(
                                                widgets::button(("launch-driver-disable-one", idx))
                                                    .small()
                                                    .danger()
                                                    .icon("power")
                                                    .label(i18n::t(if driver_busy {
                                                        "launch.diag.driver.disabling"
                                                    } else {
                                                        "launch.diag.driver.disableOne"
                                                    }))
                                                    .disabled(driver_busy)
                                                    .render(p)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.ask_disable_conflict_drivers(
                                                            vec![name.clone()],
                                                            cx,
                                                        )
                                                    })),
                                            ),
                                    );
                                }
                                panel = panel.child(
                                    h_flex().w_full().justify_end().pt(px(2.)).child(
                                        widgets::button("launch-driver-disable-all")
                                            .small()
                                            .danger()
                                            .icon("power")
                                            .label(i18n::t(if driver_busy {
                                                "launch.diag.driver.disabling"
                                            } else {
                                                "launch.diag.driver.disableAll"
                                            }))
                                            .busy(driver_busy)
                                            .disabled(driver_busy)
                                            .render(p)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.ask_disable_conflict_drivers(
                                                    all_names.clone(),
                                                    cx,
                                                )
                                            })),
                                    ),
                                );
                                el.child(panel)
                            },
                        ),
                );
            }
            body = body.child(list);
        }

        if let Some(etw) = etw {
            let summary = match etw.error.as_deref() {
                Some(err) => err.to_string(),
                None => i18n::tf(
                    "launch.diag.etwSummary",
                    &[
                        etw.captured_at.clone(),
                        etw.duration_secs.to_string(),
                        etw.stop_reason.clone(),
                        etw.matched_events.to_string(),
                        etw.total_events.to_string(),
                    ],
                ),
            };
            let etw_copy = etw.to_report_text();
            let line_count = etw.lines.len();
            let expanded = self.launch_etw_expanded;

            let mut box_el = v_flex()
                .w_full()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(6.))
                .border_1()
                .border_color(p.line)
                .bg(p.panel2)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .font_weight(widgets::W600)
                                .text_color(if etw.error.is_some() { p.warn } else { p.ink2 })
                                .child(summary),
                        )
                        .when(line_count > 0, |el| {
                            el.child(
                                widgets::button("launch-etw-toggle")
                                    .small()
                                    .quiet()
                                    .label(if expanded {
                                        i18n::t("launch.diag.collapse")
                                    } else {
                                        i18n::tf("launch.diag.expand", &[line_count.to_string()])
                                    })
                                    .tip(i18n::t(if expanded {
                                        "launch.diag.collapseTip"
                                    } else {
                                        "launch.diag.expandTip"
                                    }))
                                    .render(p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.launch_etw_expanded = !this.launch_etw_expanded;
                                        if this.launch_etw_expanded && this.launch_etw_ta.is_none() {
                                            this.ensure_launch_etw_ta(window, cx);
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(widgets::icon_button(
                            p,
                            "launch-etw-copy",
                            "copy",
                            i18n::t("launch.diag.copyCapture"),
                            false,
                            move |this, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(etw_copy.clone()));
                                this.push_toast(
                                    i18n::t("launch.diag.copiedCapture"),
                                    crate::overlay::Tone::Success,
                                    cx,
                                );
                            },
                            cx,
                        )),
                )
                .when(!etw.conclusion.is_empty(), |el| {
                    use trovepal_core::launch_diag::CaptureStatus;
                    let (accent, text) = match etw.status {
                        CaptureStatus::Running => (p.good, p.good),
                        CaptureStatus::Abnormal => (p.bad, p.bad_text),
                        CaptureStatus::Uncertain => (p.warn, p.warn),
                    };
                    let can_verify = etw.status != CaptureStatus::Running && !self.game_running;
                    let conclusion_copy =
                        i18n::tf("launch.diag.conclusion", std::slice::from_ref(&etw.conclusion));
                    el.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(10.))
                            .px(px(9.))
                            .py(px(6.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(accent.opacity(0.28))
                            .bg(accent.opacity(0.08))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .font_weight(widgets::W600)
                                    .text_color(text)
                                    .child(conclusion_copy),
                            )
                            .when(can_verify, |row| {
                                row.child(
                                    widgets::button("launch-verify-conclusion")
                                        .small()
                                        .icon("power")
                                        .label(i18n::t(if self.launch_verify_busy {
                                            "launch.diag.verifying"
                                        } else {
                                            "launch.diag.verify"
                                        }))
                                        .tip(i18n::t("launch.diag.verifyTip"))
                                        .busy(self.launch_verify_busy)
                                        .disabled(self.launch_verify_busy)
                                        .render(p)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.launch_verify_conclusion_bg(cx)
                                        })),
                                )
                            }),
                    )
                });
            if expanded && !etw.lines.is_empty() {
                let fit_h = (etw.lines.len() as f32 * 18.0 + 16.0).clamp(40.0, 220.0);
                let viewer: gpui_kit::AnyElement = match &self.launch_etw_ta {
                    Some(state) => div()
                        .w_full()
                        .h(px(fit_h))
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .child(
                            gpui_kit::component::input::Editor::new(state)
                                .readonly(true)
                                .appearance(false)
                                .bordered(false)
                                .text_size(px(11.))
                                .h_full(),
                        )
                        .into_any_element(),
                    None => {
                        let mut rows = v_flex()
                            .w_full()
                            .gap(px(2.))
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(p.line)
                            .bg(p.panel);
                        for line in &etw.lines {
                            rows = rows.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(p.ink3)
                                    .child(line.clone()),
                            );
                        }
                        rows.into_any_element()
                    }
                };
                box_el = box_el.child(viewer);
            }
            body = body.child(box_el);
        }

        if let Some(ver) = verify {
            let ver_copy = ver.to_report_text();
            body = body.child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if ver.trove_can_start { p.good } else { p.warn })
                    .bg(p.panel2)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .font_weight(widgets::W600)
                                    .text_color(if ver.trove_can_start { p.good } else { p.warn })
                                    .child(i18n::tf(
                                        "launch.diag.verifySummary",
                                        &[
                                            ver.checked_at.clone(),
                                            ver.trove_exit_info.clone(),
                                            if ver.service_log_available {
                                                ver.service_errors.len().to_string()
                                            } else {
                                                "?".into()
                                            },
                                            if ver.app_log_available {
                                                ver.app_crashes.len().to_string()
                                            } else {
                                                "?".into()
                                            },
                                        ],
                                    )),
                            )
                            .child(widgets::icon_button(
                                p,
                                "launch-verify-copy",
                                "copy",
                                i18n::t("launch.diag.copyVerify"),
                                false,
                                move |this, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(ver_copy.clone()));
                                    this.push_toast(
                                        i18n::t("launch.diag.copiedVerify"),
                                        crate::overlay::Tone::Success,
                                        cx,
                                    );
                                },
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink2)
                            .child(ver.summary.clone()),
                    ),
            );
        }

        self.settings_group(p, "infoCircle", i18n::t("launch.diag.title"), body)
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
                    i18n::tf("launch.captchaOnNode", std::slice::from_ref(up))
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
