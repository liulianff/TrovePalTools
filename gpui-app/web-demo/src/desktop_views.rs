//! Browser adapters for the desktop page frames. Data, paths and operations stay synthetic.
use super::*;
use crate::demo_pages::Status;

const TARGETS: [(&str, &str); 3] = [
    ("SteamLive", "Steam Live"),
    ("SteamPTS", "Steam PTS"),
    ("GlyphLive", "Glyph Live"),
];
impl ModDemo {
    pub(super) fn game(&self) -> &demo_pages::GameSettings {
        &self.work.games[Self::target_index(self.work.install_target)]
    }
    pub(super) fn translation_latest(&self) -> bool {
        matches!(self.work.status, Status::Idle | Status::Success)
    }
    pub(super) fn translation_state(&self, p: &Palette) -> (&'static str, Hsla) {
        match self.work.status {
            Status::Running(_) => (self.word("检查中", "Checking"), p.sky),
            Status::Failed => (self.word("检查失败", "Check failed"), p.bad),
            Status::Cancelled => (self.word("已取消", "Cancelled"), p.ink3),
            _ => (self.word("已是最新", "Up to date"), p.good),
        }
    }

    fn group(&self, p: &Palette, icon: &'static str, title: &'static str, rows: Div) -> Div {
        shared_ui::settings_group(p, icon, title.into(), rows)
    }
    fn desc(&self, p: &Palette, text: impl Into<SharedString>) -> Div {
        div()
            .text_size(px(11.5))
            .text_color(p.ink3)
            .child(text.into())
    }
    fn tile(&self, p: &Palette, icon: &'static str) -> Div {
        div()
            .size(px(28.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(if p.is_prism() { 9. } else { 6. }))
            .bg(p.panel2)
            .border_1()
            .border_color(p.line)
            .child(widgets::icon(icon, !p.is_prism(), 15.).text_color(p.ink2))
    }
    fn target_tabs(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        widgets::segmented(
            p,
            "sample-install-target",
            TARGETS
                .into_iter()
                .map(|(key, title)| widgets::seg_opt(key, title))
                .collect(),
            self.work.install_target,
            matches!(self.work.status, Status::Running(_)),
            |this, id, _, cx| {
                if this.page == Page::Main && this.work.install_target != id {
                    this.work.status = Status::Idle;
                }
                this.work.install_target = id;
                cx.notify();
            },
            cx,
        )
    }
    fn target_name(&self) -> &'static str {
        TARGETS
            .iter()
            .find(|(id, _)| *id == self.work.install_target)
            .map(|(_, label)| *label)
            .unwrap_or("Steam Live")
    }

    pub(super) fn content_header(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let (page, _, zh, en) = self.page.nav();
        let (status, tone) = self.translation_state(p);
        let (desc, action): (&str, Option<AnyElement>) = match self.page {
            Page::Main => (
                self.word(
                    "自动获取 trovepal 汉化更新，直接写入游戏语言目录（模拟）",
                    "Check translations, game language, and fonts.",
                ),
                Some(
                    widgets::badge(
                        p,
                        status,
                        if self.translation_latest() {
                            p.good_text
                        } else {
                            tone
                        },
                        tone.opacity(0.38),
                        tone.opacity(0.08),
                        true,
                        false,
                    )
                    .into_any_element(),
                ),
            ),
            Page::Launch => (
                self.word(
                    "启动游戏、网络加速与账号入口。",
                    "Game launch, network acceleration, and account links.",
                ),
                Some(
                    h_flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            widgets::button("launch-install-settings")
                                .small()
                                .icon("folder")
                                .label(self.word("安装设置", "Install settings"))
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.work.settings_tab = "install";
                                    this.go(Page::Settings, cx);
                                })),
                        )
                        .child(
                            widgets::button("launch-accel-settings")
                                .small()
                                .icon("gear")
                                .label(self.word("加速设置", "Network settings"))
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.work.settings_tab = "accel";
                                    this.go(Page::Settings, cx);
                                })),
                        )
                        .into_any_element(),
                ),
            ),
            Page::Settings => (
                self.word(
                    "调整界面、游戏目标、路径与启动项。",
                    "Appearance, game target, paths, and startup.",
                ),
                None,
            ),
            Page::Online => (
                self.word(
                    "从 Trovesaurus 目录下载模组，下载后导入当前游戏目标（仅模拟）",
                    "Download mods from the catalog and import into the active target (simulated).",
                ),
                Some(
                    h_flex()
                        .gap(px(7.))
                        .items_center()
                        .child(
                            widgets::button("catalog-downloads-toggle")
                                .small()
                                .icon("download")
                                .label(self.word("下载记录", "Downloads"))
                                .disabled(true)
                                .render(p),
                        )
                        .child(widgets::segmented(
                            p,
                            "catalog-view-mode",
                            vec![
                                widgets::seg_opt("list", self.word("列表", "List")),
                                widgets::seg_opt("grid", self.word("网格", "Grid")),
                            ],
                            if self.work.catalog_grid {
                                "grid"
                            } else {
                                "list"
                            },
                            false,
                            |this, id, _, cx| {
                                this.work.catalog_grid = id == "grid";
                                cx.notify();
                            },
                            cx,
                        ))
                        .child(
                            widgets::button("catalog-refresh")
                                .small()
                                .icon("refresh")
                                .label(self.word("刷新", "Refresh"))
                                .disabled(matches!(self.work.status, Status::Running(_)))
                                .render(p)
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.work.online_empty = false;
                                    this.work.catalog_tag = "all";
                                    this.work.status = Status::Idle;
                                    this.catalog_search
                                        .update(cx, |input, cx| input.set_value("", w, cx));
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                ),
            ),
            Page::About => (
                self.word(
                    "版本信息、更新检查和开源许可。",
                    "Version information, update check, and open-source licenses.",
                ),
                None,
            ),
            Page::Mods => ("", None),
        };
        shared_ui::page_header_with_actions(
            p,
            self.word(zh, en).into(),
            desc.into(),
            if self.page == Page::Online {
                "catalog"
            } else {
                page
            },
            action,
        )
    }

    pub(super) fn home_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let hero = self.translation_hero(p, cx);
        v_flex()
            .gap(px(if p.is_prism() { 12. } else { 10. }))
            .child(hero)
            .child(self.game_settings(p, cx))
    }
    fn translation_hero(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let prism = p.is_prism();
        let running = matches!(self.work.status, Status::Running(_));
        let (icon, tint, ink, badge, badge_bg, bricks, bar) = match self.work.status {
            Status::Idle | Status::Success => (
                "checkCircle",
                p.tint_mint,
                p.ink_mint,
                self.word("已是最新", "Up to date"),
                p.mint,
                7,
                p.good,
            ),
            Status::Failed => (
                "alert",
                p.tint_coral,
                p.ink_coral,
                self.word("失败", "Failed"),
                p.coral,
                3,
                p.bad,
            ),
            Status::Running(n) => (
                "refresh",
                p.tint_purple,
                p.ink_purple,
                self.word("检查中", "Checking"),
                p.sun,
                ((u16::from(n) * 7 + 50) / 100).max(1),
                p.sky,
            ),
            _ => (
                "spark",
                p.tint_purple,
                p.ink_purple,
                self.word("待检查", "Ready"),
                p.panel,
                2,
                p.accent,
            ),
        };
        let title: SharedString = if self.translation_latest() {
            self.word("已更新到最新版本", "Updated to the latest version")
                .into()
        } else {
            self.status_label()
        };
        let heading = div()
            .text_size(px(if prism { 21. } else { 16.5 }))
            .font_weight(if prism { widgets::W900 } else { widgets::W650 })
            .text_color(if self.translation_latest() {
                if prism {
                    p.ink_mint
                } else {
                    p.good_text
                }
            } else {
                p.ink
            })
            .child(title);
        let hint = div()
            .text_size(px(if prism { 12.5 } else { 12. }))
            .text_color(if prism { p.ink2 } else { p.ink3 })
            .child(self.word(
                "检查示例版本，预览汉化更新流程",
                "Preview a translation check with sample data",
            ));
        let check = widgets::button("check-idle")
            .primary()
            .icon(if running { "close" } else { "refresh" })
            .label(if running {
                self.word("取消", "Cancel")
            } else if self.work.status == Status::Failed {
                self.word("重试", "Retry")
            } else {
                self.word("重新检查汉化", "Check again")
            })
            .render(p)
            .on_click(cx.listener(|this, _, _, cx| {
                if matches!(this.work.status, Status::Running(_)) {
                    this.work.job.take();
                    this.work.status = Status::Cancelled;
                    cx.notify();
                } else {
                    this.start_mock(false, cx)
                }
            }));
        let tip_color = if prism { p.ink2 } else { p.ink3 };
        let tip = h_flex()
            .items_center()
            .gap(px(6.))
            .text_color(tip_color)
            .child(widgets::icon("infoCircle", !prism, 12.).text_color(tip_color))
            .child(div().text_size(px(11.5)).child(self.word(
                "按设置的间隔自动检查，不会自动下载",
                "No network requests or game file changes",
            )))
            .child(div().flex_1())
            .when(!running, |row| {
                row.child(
                    div()
                        .id("translation-fail")
                        .text_size(px(11.5))
                        .text_color(p.accent_text)
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .child(self.word("模拟失败", "Simulate failure"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !matches!(this.work.status, Status::Running(_)) {
                                this.work.fail_next = true;
                                this.start_mock(false, cx);
                            }
                        })),
                )
            });
        let progress = match self.work.status {
            Status::Running(n) => Some(widgets::progress(p, f64::from(n))),
            _ => None,
        };
        if !prism {
            return v_flex()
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
                )
                .child(
                    h_flex()
                        .items_start()
                        .gap(px(12.))
                        .child(
                            div()
                                .size(px(32.))
                                .rounded(px(8.))
                                .bg(bar.opacity(0.1))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(widgets::icon(icon, true, 17.).text_color(bar)),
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
                                        .child(
                                            widgets::icon("spark", true, 12.).text_color(p.accent),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(p.ink3)
                                                .child(self.word("汉化更新", "Translations")),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(div().size(px(5.)).rounded_full().bg(bar))
                                        .child(heading),
                                ),
                        )
                        .child(check),
                )
                .children(progress)
                .child(
                    tip.w_full()
                        .mt(px(12.))
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(p.line),
                );
        }
        let left = v_flex()
            .flex_1()
            .min_w_0()
            .gap(px(9.))
            .pt(px(16.))
            .px(px(18.))
            .pb(px(14.))
            .child(heading)
            .child(hint)
            .child(h_flex().mt(px(1.)).child(check))
            .children(progress)
            .child(tip);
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
                    .child(widgets::icon(icon, false, 26.).text_color(ink)),
            )
            .child(widgets::sticker_badge(p, badge, badge_bg))
            .child(h_flex().gap(px(4.)).children((0..7).map(|i| {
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
            })));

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
    fn operation_card(
        &self,
        p: &Palette,
        title: &'static str,
        install: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let tone = match self.work.status {
            Status::Success => p.good_text,
            Status::Failed => p.bad_text,
            Status::Running(_) => p.sky,
            _ => p.ink,
        };
        shared_ui::panel(p, 16., 3.)
            .p_4()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .min_w_0()
                            .child(self.tile(p, "refresh"))
                            .child(
                                v_flex().gap_1().child(self.desc(p, title)).child(
                                    div()
                                        .text_size(px(17.))
                                        .font_weight(widgets::W700)
                                        .text_color(tone)
                                        .child(self.status_label()),
                                ),
                            ),
                    )
                    .child(self.simulation_actions(p, cx, install)),
            )
            .when_some(
                match self.work.status {
                    Status::Running(n) => Some(n),
                    _ => None,
                },
                |el, n| el.child(widgets::progress(p, f64::from(n))),
            )
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(p.line)
                    .child(self.desc(
                        p,
                        self.word(
                            "网页演示不会写入游戏文件，也不会获取联网数据。",
                            "No network request or game-file change is made by the demo.",
                        ),
                    )),
            )
    }

    fn game_settings(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let lang = self.game_column(p, false, cx);
        let fonts = self.game_column(p, true, cx);
        let prism = p.is_prism();
        let heading = v_flex()
            .gap(px(if prism { 0. } else { 2. }))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(if prism { widgets::W800 } else { widgets::W650 })
                    .child(self.word("游戏设置", "Game settings")),
            )
            .child(self.desc(
                p,
                self.word(
                    "点开对应行即可切换，改动立即生效",
                    "Select a row to change the sample settings.",
                ),
            ));
        let head = h_flex()
            .items_center()
            .gap(px(10.))
            .px(px(16.))
            .pt(px(if prism { 14. } else { 12. }))
            .pb(px(if prism { 10. } else { 9. }))
            .when(prism, |r| {
                r.child(
                    self.tile(p, "gear")
                        .bg(p.tint_mint)
                        .border_2()
                        .border_color(p.line2),
                )
            })
            .child(heading);
        let directory = h_flex()
            .items_center()
            .gap(px(11.))
            .min_h(px(46.))
            .py_2()
            .px(px(17.))
            .border_t_1()
            .border_color(p.line)
            .when(prism, |r| {
                r.mx(px(12.))
                    .rounded(px(12.))
                    .border_2()
                    .border_color(p.line2)
                    .px(px(12.))
            })
            .child(self.tile(p, "folder"))
            .child(
                v_flex()
                    .flex_1()
                    .gap(px(1.))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(widgets::W600)
                            .child(format!(
                                "{} · {}",
                                self.word("游戏目录", "Game folder"),
                                self.target_name()
                            )),
                    )
                    .child(self.desc(
                        p,
                        self.word("游戏根目录(只读展示)", "Game directory (read-only sample)"),
                    )),
            )
            .child(
                self.desc(
                    p,
                    match self.work.install_target {
                        "SteamPTS" => r"D:\Game\Steam\steamapps\common\Trove\Games\Trove\PTS",
                        "GlyphLive" => r"D:\Game\Glyph\Games\Trove\Live",
                        _ => r"D:\Game\Steam\steamapps\common\Trove\Games\Trove\Live",
                    },
                )
                .font_family(widgets::MONO_FONT)
                .text_color(p.ink2),
            );
        shared_ui::panel(p, 20., 3.)
            .child(head)
            .child(directory)
            .child(
                shared_ui::game_settings_columns()
                    .when(prism, |el| el.pt(px(10.)).px(px(12.)).pb(px(12.)))
                    .child(lang)
                    .child(fonts),
            )
    }

    fn game_column(&self, p: &Palette, font: bool, cx: &mut Context<Self>) -> Div {
        let game = self.game();
        let target = Self::target_index(self.work.install_target);
        let prism = p.is_prism();
        let (key, icon, title, options, current) = if font {
            (
                "game-font",
                "type",
                self.word("游戏字体", "Game font"),
                [
                    ("HarmonyOS Sans SC Medium", "字"),
                    ("HarmonyOS Sans SC Regular", "H"),
                    ("HarmonyOS Sans SC Light", "H"),
                    ("HarmonyOS Sans SC Bold", "H"),
                    (self.word("导入示例字体", "Imported sample"), "T"),
                ],
                game.font,
            )
        } else {
            (
                "game-language",
                "globe",
                self.word("游戏显示语言", "Game language"),
                [
                    ("Chinese-3.6.4", "zh-Hans"),
                    ("Deutsch", "de"),
                    ("English", "en"),
                    ("Español", "es"),
                    ("", ""),
                ],
                game.language,
            )
        };
        let head = h_flex()
            .items_center()
            .gap(px(11.))
            .h(px(40.))
            .px(px(10.))
            .child(self.tile(p, icon))
            .child(
                div()
                    .flex_none()
                    .font_weight(widgets::W600)
                    .text_size(px(13.5))
                    .child(title),
            )
            .child(div().flex_1())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.5))
                    .text_color(p.ink2)
                    .child(options[current].0),
            )
            .when(font, |el| {
                el.child(
                    div()
                        .id("font-import")
                        .size(px(22.))
                        .flex_none()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_color(p.ink3)
                        .hover(|el| el.bg(p.accent_soft).text_color(p.accent_text))
                        .child(widgets::icon("upload", !prism, 14.).text_color(p.ink3))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let game = &mut this.work.games[target];
                            game.imported = true;
                            game.font = 4;
                            cx.notify();
                        })),
                )
            });
        let rows = [4usize, 0, 1, 2, 3]
            .into_iter()
            .skip(usize::from(!font || !game.imported))
            .map(|i| {
                let (name, code) = options[i];
                let active = current == i;
                let download = font && i > 0 && i < 4 && !game.downloaded[i];
                let small =
                    |text: &'static str| div().text_size(px(10.5)).text_color(p.ink3).child(text);
                h_flex()
                    .id((key, i))
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .h(px(if prism { 34. } else { 32. }))
                    .px(px(10.))
                    .rounded(px(if prism && active { 9. } else { 5. }))
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .when(active, |row| {
                        if prism {
                            row.bg(p.tint_mint)
                                .border_2()
                                .border_color(p.line)
                                .shadow(widgets::hard_shadow(p, 1.5))
                        } else {
                            row.bg(p.accent_soft)
                                .border_1()
                                .border_color(p.accent.opacity(0.38))
                        }
                    })
                    .when(!active, |row| {
                        row.border_1()
                            .border_color(transparent_black())
                            .hover(|s| s.bg(p.accent_soft))
                    })
                    .child(div().w(px(16.)).flex_none().when(active, |el| {
                        el.child(widgets::icon("check", !prism, 13.).text_color(p.accent_text))
                    }))
                    .when(font, |row| row.child(small(code).w(px(16.)).flex_none()))
                    .child(div().whitespace_nowrap().child(name))
                    .when(!font, |row| row.child(small(code).flex_none()))
                    .when(font && i == 0, |row| {
                        row.child(
                            small(self.word("默认", "Default"))
                                .px(px(5.))
                                .rounded(px(3.))
                                .border_1()
                                .border_color(p.accent.opacity(0.38))
                                .bg(p.accent_soft)
                                .text_color(p.accent_text),
                        )
                    })
                    .when(font, |row| row.child(div().flex_1()))
                    .when(active || download, |row| {
                        row.child(
                            small(if active {
                                self.word("使用中", "Active")
                            } else {
                                self.word("下载", "Download")
                            })
                            .flex_none()
                            .font_weight(widgets::W600)
                            .text_color(p.accent_text),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let game = &mut this.work.games[target];
                        if font {
                            if i < 4 {
                                game.downloaded[i] = true;
                            }
                            game.font = i;
                        } else {
                            game.language = i;
                        }
                        cx.notify();
                    }))
            });
        v_flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(if prism { 14. } else { 8. }))
            .when(prism, |r| r.border_2().border_color(p.line2).bg(p.panel))
            .when(!prism, |r| r.border_1().border_color(p.line).bg(p.panel2))
            .child(head)
            .child(
                v_flex()
                    .gap(px(2.))
                    .pt(px(4.))
                    .pb(px(6.))
                    .px(px(6.))
                    .border_t_1()
                    .border_dashed()
                    .border_color(if prism { p.line_soft } else { p.line2 })
                    .children(rows),
            )
    }
    pub(super) fn settings_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let nav_items = [
            ("general", self.word("常规", "General")),
            ("accel", self.word("网络加速", "Network")),
            ("look", self.word("外观与语言", "Appearance")),
            ("install", self.word("安装目标", "Installation")),
            ("data", self.word("用户数据", "Data")),
        ]
        .into_iter()
        .map(|(id, label)| {
            let active = self.work.settings_tab == id;
            crate::views::settings::sub_nav_item(p, id, label, active)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.work.settings_tab = id;
                    cx.notify();
                }))
                .into_any_element()
        })
        .collect();
        let sample = self.word(
            "仅改变演示状态，刷新后重置。",
            "Changes only affect this demo and reset on reload.",
        );
        let view = match self.work.settings_tab {
            "general" => self.group(
                p,
                "power",
                self.word("启动", "Startup"),
                v_flex()
                    .child(shared_ui::set_line(
                        p,
                        "demo-autostart",
                        self.word("开机自启（模拟）", "Start at sign-in (simulated)")
                            .into(),
                        sample.into(),
                        widgets::toggle(
                            p,
                            "autostart",
                            self.work.autostart,
                            false,
                            true,
                            |this, v, cx| {
                                this.work.autostart = v;
                                cx.notify();
                            },
                            cx,
                        )
                        .into_any_element(),
                    ))
                    .child(shared_ui::set_line(
                        p,
                        "demo-interval",
                        self.word("自动检查间隔", "Auto check interval").into(),
                        sample.into(),
                        widgets::segmented(
                            p,
                            "interval",
                            vec![
                                widgets::seg_opt("30", "30 min"),
                                widgets::seg_opt("60", "1 h"),
                                widgets::seg_opt("120", "2 h"),
                            ],
                            self.work.interval,
                            false,
                            |this, id, _, cx| {
                                this.work.interval = id;
                                cx.notify();
                            },
                            cx,
                        )
                        .into_any_element(),
                    )),
            ),
            "look" => {
                let prefs = theme::current_prefs();
                let lang = widgets::segmented(
                    p,
                    "ui-lang",
                    vec![
                        widgets::seg_opt("zh", "简体中文"),
                        widgets::seg_opt("en", "English"),
                    ],
                    if self.english { "en" } else { "zh" },
                    false,
                    |this, id, _, cx| {
                        this.english = id == "en";
                        cx.notify();
                    },
                    cx,
                );
                let mut schemes = h_flex().gap(px(6.)).flex_wrap();
                for scheme in theme::AccentScheme::PRESETS {
                    let active = prefs.scheme == scheme;
                    schemes = schemes.child(
                        crate::views::settings::scheme_chip(p, scheme, self.dark, active).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let mut next = theme::current_prefs();
                                next.scheme = scheme;
                                theme::apply_prefs(cx, &next, this.dark);
                                cx.notify();
                            }),
                        ),
                    );
                }
                let radius = widgets::segmented(
                    p,
                    "radius-tier",
                    vec![
                        widgets::seg_opt("sharp", self.word("锐利", "Sharp")),
                        widgets::seg_opt("default", self.word("标准", "Default")),
                        widgets::seg_opt("soft", self.word("柔和", "Soft")),
                    ],
                    prefs.radius.as_str(),
                    false,
                    |this, id, _, cx| {
                        let mut next = theme::current_prefs();
                        next.radius = theme::RadiusTier::parse(id);
                        theme::apply_prefs(cx, &next, this.dark);
                        cx.notify();
                    },
                    cx,
                );
                let scale = widgets::segmented(
                    p,
                    "font-scale",
                    vec![
                        widgets::seg_opt("compact", self.word("紧凑", "Compact")),
                        widgets::seg_opt("default", self.word("标准", "Default")),
                        widgets::seg_opt("comfortable", self.word("宽松", "Comfortable")),
                    ],
                    prefs.scale.as_str(),
                    false,
                    |this, id, _, cx| {
                        let mut next = theme::current_prefs();
                        next.scale = theme::FontScale::parse(id);
                        theme::apply_prefs(cx, &next, this.dark);
                        cx.notify();
                    },
                    cx,
                );
                self.group(
                    p,
                    "globe",
                    self.word("外观与语言", "Appearance and language"),
                    v_flex()
                        .child(shared_ui::set_line(
                            p,
                            "set-language",
                            self.word("界面语言", "Interface language").into(),
                            sample.into(),
                            lang.into_any_element(),
                        ))
                        .child(shared_ui::set_line(
                            p,
                            "set-motion",
                            self.word("界面动画", "Interface motion").into(),
                            sample.into(),
                            widgets::toggle(
                                p,
                                "motion",
                                !self.work.reduced_motion,
                                false,
                                true,
                                |this, on, cx| {
                                    this.work.reduced_motion = !on;
                                    theme::set_motion(on);
                                    cx.notify();
                                },
                                cx,
                            )
                            .into_any_element(),
                        ))
                        .child(
                            v_flex()
                                .id("set-scheme")
                                .w_full()
                                .gap(px(8.))
                                .py(px(10.))
                                .px(px(14.))
                                .border_t_1()
                                .border_color(p.line)
                                .child(
                                    v_flex()
                                        .gap(px(2.))
                                        .child(
                                            div()
                                                .text_size(px(13.))
                                                .font_weight(widgets::W600)
                                                .text_color(p.ink)
                                                .child(self.word("配色方案", "Color scheme")),
                                        )
                                        .child(self.desc(p, sample)),
                                )
                                .child(schemes),
                        )
                        .child(shared_ui::set_line(
                            p,
                            "set-radius",
                            self.word("圆角风格", "Corner radius").into(),
                            sample.into(),
                            radius.into_any_element(),
                        ))
                        .child(shared_ui::set_line(
                            p,
                            "set-scale",
                            self.word("字号大小", "Font scale").into(),
                            sample.into(),
                            scale.into_any_element(),
                        ))
                        .child(shared_ui::set_line(
                            p,
                            "set-dark",
                            self.word("深色模式", "Dark mode").into(),
                            sample.into(),
                            widgets::toggle(
                                p,
                                "dark-mode",
                                self.dark,
                                false,
                                true,
                                |this, on, cx| {
                                    this.dark = on;
                                    theme::apply_prefs(cx, &theme::current_prefs(), on);
                                    cx.notify();
                                },
                                cx,
                            )
                            .into_any_element(),
                        )),
                )
            }
            "accel" => v_flex().gap_3().child(
                self.group(
                    p,
                    "spark",
                    self.word("Hosts 网络加速", "Hosts acceleration"),
                    v_flex().child(shared_ui::set_line(
                        p,
                        "settings-hosts",
                        self.word("节点加速", "Acceleration").into(),
                        self.word(
                            "桌面专用，网页不改 hosts。",
                            "Desktop only; no hosts file is changed.",
                        )
                        .into(),
                        self.desc(p, self.word("不可用", "Unavailable"))
                            .into_any_element(),
                    )),
                ),
            ),
            "install" => v_flex()
                .gap_3()
                .child(self.group(
                    p,
                    "target",
                    self.word("安装目标", "Installation target"),
                    v_flex().child(shared_ui::set_line(
                        p,
                        "default-target",
                        self.word("当前配置", "Default setup").into(),
                        sample.into(),
                        self.target_tabs(p, cx).into_any_element(),
                    )),
                ))
                .child(
                    self.group(
                        p,
                        "folder",
                        self.word("自定义安装路径", "Custom installation paths"),
                        v_flex().child(shared_ui::set_line(
                            p,
                            "sample-path",
                            self.word("自定义 Live 根目录", "Custom Live directory")
                                .into(),
                            sample.into(),
                            self.desc(
                                p,
                                if self.work.install_target == "SteamPTS" {
                                    "<sample>/Trove/PTS"
                                } else {
                                    "<sample>/Trove/Live"
                                },
                            )
                            .font_family(widgets::MONO_FONT)
                            .into_any_element(),
                        )),
                    ),
                ),
            _ => self.group(
                p,
                "folder",
                self.word("用户数据", "User data"),
                v_flex().child(shared_ui::set_line(
                    p,
                    "user-data",
                    self.word("数据目录", "Data directory").into(),
                    self.word("此演示不保存配置。", "The demo does not save settings.")
                        .into(),
                    self.desc(p, self.word("仅内存", "Memory only"))
                        .into_any_element(),
                )),
            ),
        };
        crate::views::settings::layout(p, nav_items, view.into_any_element())
    }

    pub(super) fn launch_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let accel_on = self.work.accel_running;
        let (status_text, fg, border, bg) = if accel_on {
            (
                self.word("加速中", "Accelerating"),
                p.good_text,
                p.good.opacity(0.35),
                p.good.opacity(0.08),
            )
        } else {
            (
                self.word("已停止", "Stopped"),
                p.ink3,
                p.line2,
                p.panel2,
            )
        };
        let launch_card = h_flex()
            .w_full()
            .items_center()
            .gap(px(11.))
            .min_h(px(46.))
            .py_2()
            .px(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(self.tile(p, "power").size(px(26.)))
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
                            .child(self.work_title()),
                    )
                    .child(self.desc(
                        p,
                        self.word(
                            "通过 Glyph 客户端启动游戏（仅模拟）",
                            "Launch via Glyph client (simulated only)",
                        ),
                    )),
            )
            .child(
                widgets::button("launch-glyph")
                    .primary()
                    .icon("power")
                    .label(self.word("启动 Glyph", "Launch Glyph"))
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.work.status = Status::Success;
                        cx.notify();
                    })),
            );
        let service_card = h_flex()
            .w_full()
            .items_center()
            .gap(px(11.))
            .min_h(px(46.))
            .py_2()
            .px(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(p.line)
            .bg(p.panel)
            .child(self.tile(p, "spark").size(px(26.)))
            .child(
                v_flex()
                    .gap(px(3.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(widgets::W600)
                                    .text_color(p.ink2)
                                    .child(self.word("加速服务", "Acceleration service")),
                            )
                            .child(widgets::badge(p, status_text, fg, border, bg, true, false)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                h_flex()
                                    .id("accel-toggle-game")
                                    .items_center()
                                    .gap(px(5.))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .text_color(if self.work.accel_game {
                                        p.ink
                                    } else {
                                        p.ink3
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.work.accel_running {
                                            this.work.accel_game = !this.work.accel_game;
                                            cx.notify();
                                        }
                                    }))
                                    .child(div().size(px(8.)).rounded_full().bg(
                                        if self.work.accel_game {
                                            p.accent
                                        } else {
                                            p.line2
                                        },
                                    ))
                                    .child(self.word("游戏更新", "Game update")),
                            )
                            .child(
                                h_flex()
                                    .id("accel-toggle-captcha")
                                    .items_center()
                                    .gap(px(5.))
                                    .cursor_pointer()
                                    .text_size(px(11.5))
                                    .text_color(if self.work.accel_captcha {
                                        p.ink
                                    } else {
                                        p.ink3
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.work.accel_running {
                                            this.work.accel_captcha = !this.work.accel_captcha;
                                            cx.notify();
                                        }
                                    }))
                                    .child(div().size(px(8.)).rounded_full().bg(
                                        if self.work.accel_captcha {
                                            p.accent
                                        } else {
                                            p.line2
                                        },
                                    ))
                                    .child(self.word("验证码加速", "Captcha proxy")),
                            ),
                    ),
            )
            .child(
                widgets::button("accel-start-stop")
                    .primary()
                    .icon(if accel_on { "close" } else { "spark" })
                    .label(if accel_on {
                        self.word("停止加速", "Stop")
                    } else {
                        self.word("启动加速", "Start")
                    })
                    .render(p)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.work.accel_running = !this.work.accel_running;
                        this.work.status = if this.work.accel_running {
                            Status::Success
                        } else {
                            Status::Idle
                        };
                        cx.notify();
                    })),
            );
        let accounts_card = self.group(
            p,
            "accounts",
            self.word("账号注册与社区", "Accounts and community"),
            v_flex()
                .w_full()
                .gap(px(10.))
                .py(px(8.))
                .child(self.desc(
                    p,
                    self.word(
                        "网页演示不发起登录或打开第三方页面。",
                        "The demo does not initiate sign-in or open third-party pages.",
                    ),
                ))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(8.))
                        .flex_wrap()
                        .children(["Glyph", "Trove", "Trovesaurus"].map(|name| {
                            widgets::button(name)
                                .small()
                                .icon("external")
                                .label(name)
                                .disabled(true)
                                .render(p)
                        })),
                )
                .when(!accel_on, |el| {
                    el.child(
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
                                    .child(self.word(
                                        "未开启验证码反代时，注册页的谷歌验证码可能无法加载。",
                                        "Without captcha proxy enabled, Google reCAPTCHA may fail to load.",
                                    )),
                            ),
                    )
                }),
        );
        v_flex()
            .gap(px(12.))
            .child(launch_card)
            .child(service_card)
            .child(accounts_card)
    }

    pub(super) fn catalog_indices(&self, cx: &Context<Self>) -> Vec<usize> {
        if self.work.online_empty {
            return Vec::new();
        }
        let q = self.catalog_search.read(cx).value().trim().to_lowercase();
        let mut rows = (0..CATALOG.len())
            .filter(|&i| {
                let sample = &CATALOG[i].0;
                (self.work.catalog_tag == "all" || self.work.catalog_tag == sample.tag)
                    && (sample.title.contains(&q) || sample.name.to_lowercase().contains(&q))
            })
            .collect::<Vec<_>>();
        match self.work.catalog_sort {
            "name" => rows.sort_by_key(|&i| CATALOG[i].0.name),
            "date" => rows.reverse(),
            "downloads" => rows.sort_by_key(|&i| std::cmp::Reverse(CATALOG[i].1)),
            _ => {}
        }
        rows
    }
    pub(super) fn catalog_content(
        &self,
        p: &Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = self.catalog_indices(cx);
        let sort = widgets::segmented(
            p,
            "catalog-sort",
            vec![
                widgets::seg_opt("hot", self.word("热门", "Popular")),
                widgets::seg_opt("downloads", self.word("下载量", "Downloads")),
                widgets::seg_opt("date", self.word("更新", "Updated")),
                widgets::seg_opt("name", self.word("名称", "Name")),
            ],
            self.work.catalog_sort,
            true,
            |this, id, _, cx| {
                this.work.catalog_sort = id;
                cx.notify();
            },
            cx,
        );
        let search = widgets::input_shell(
            p,
            widgets::input_focused(self.catalog_search.clone(), cx, window),
            Input::new(&self.catalog_search)
                .cleanable(true)
                .focus_bordered(false),
        );
        let toolbar = v_flex()
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(9.))
                    .child(sort)
                    .child(div().w(px(280.)).flex_none().child(search))
                    .child(div().flex_1())
                    .child(self.desc(p, self.target_name()))
                    .child(self.desc(p, format!("{} {}", self.word("共", "Total"), shown.len()))),
            )
            .child(
                h_flex()
                    .gap(px(5.))
                    .children(["all", "texture", "ui"].map(|tag| {
                        shared_ui::mods_chip(
                            p,
                            tag.into(),
                            self.tag_name(tag).into(),
                            self.work.catalog_tag == tag,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.work.catalog_tag = tag;
                            cx.notify();
                        }))
                    }))
                    .child(div().flex_1())
                    .child(
                        self.action(
                            p,
                            "catalog-empty",
                            if self.work.online_empty {
                                self.word("恢复示例目录", "Restore sample catalog")
                            } else {
                                self.word("模拟空目录", "Show empty catalog")
                            },
                            matches!(self.work.status, Status::Running(_)),
                            |this, _, cx| {
                                this.work.online_empty = !this.work.online_empty;
                                this.work.status = Status::Idle;
                                cx.notify();
                            },
                            cx,
                        )
                        .when(p.is_prism(), |b| b.h(px(26.))),
                    ),
            );
        let mut rows = v_flex()
            .id("catalog-sample-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        if shown.is_empty() {
            rows = rows.child(widgets::empty_state(
                p,
                "search",
                self.word("没有匹配的模组", "No matching mods"),
                self.word(
                    "请调整筛选或刷新示例目录。",
                    "Adjust filters or refresh the sample catalog.",
                ),
                None,
            ));
        }
        for i in shown.iter().copied() {
            let (sample, downloads) = &CATALOG[i];
            let tag = sample.tag;
            let title = self.word(sample.title, sample.name);
            let installed = self.install_library().contains(sample.id);
            let active = self.work.online_selection == i && self.work.catalog_detail;
            let running = matches!(self.work.status, Status::Running(_));
            let recent = if i == 0 { 89 } else { 42 };
            rows = rows.child(
                shared_ui::mod_row(p, ("catalog-row", i).into(), true, false, active, 68.)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.work.online_selection == i && this.work.catalog_detail {
                            this.work.catalog_detail = false;
                        } else {
                            this.work.online_selection = i;
                            this.work.catalog_detail = true;
                        }
                        this.work.status = Status::Idle;
                        cx.notify();
                    }))
                    .justify_center()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                shared_ui::mod_thumb(p, SharedString::from(format!("cat-thumb-{i}")).into())
                                    .child(shared_ui::mod_thumb_placeholder(p, title)),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                div()
                                                    .text_size(px(13.5))
                                                    .font_weight(widgets::W650)
                                                    .text_color(p.ink)
                                                    .truncate()
                                                    .child(title),
                                            )
                                            .child(shared_ui::mod_tag_pill(
                                                p,
                                                SharedString::from(format!("cat-tag-{i}")),
                                                self.tag_name(tag).to_owned(),
                                                self.work.catalog_tag == tag,
                                            ))
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(3.))
                                                    .h(px(20.))
                                                    .px(px(6.))
                                                    .rounded(px(10.))
                                                    .border_1()
                                                    .border_color(p.bad.opacity(0.35))
                                                    .bg(p.bad.opacity(0.08))
                                                    .text_size(px(10.5))
                                                    .font_weight(widgets::W600)
                                                    .text_color(p.bad_text)
                                                    .child(div().size(px(4.)).rounded_full().bg(p.bad))
                                                    .child(self.word("热门", "Hot")),
                                            ),
                                    )
                                    .child(
                                        self.desc(
                                            p,
                                            format!(
                                                "TrovePal · {} {recent} · {} {downloads} · {}: 1.0 · {}: TMOD",
                                                self.word("近期下载", "Recent"),
                                                self.word("总下载", "Total"),
                                                self.word("版本", "Ver"),
                                                self.word("类型", "Type"),
                                            ),
                                        )
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(if installed {
                                        widgets::badge(
                                            p,
                                            self.word("已安装", "Installed"),
                                            p.good_text,
                                            p.good.opacity(0.35),
                                            p.good.opacity(0.08),
                                            false,
                                            false,
                                        )
                                        .into_any_element()
                                    } else {
                                        widgets::button(SharedString::from(format!("install-{}", sample.id)))
                                            .small()
                                            .icon("download")
                                            .label(self.word("下载", "Download"))
                                            .disabled(running)
                                            .render(p)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.work.online_selection = i;
                                                this.work.catalog_detail = true;
                                                this.start_mock(true, cx);
                                            }))
                                            .into_any_element()
                                    })
                                    .child(widgets::icon("external", true, 12.).text_color(p.ink3))
                                    .child(
                                        div()
                                            .font_family(widgets::MONO_FONT)
                                            .text_size(px(11.))
                                            .text_color(p.ink3)
                                            .whitespace_nowrap()
                                            .child(sample.version),
                                    ),
                            ),
                    ),
            );
        }
        let body_panel = if self.work.catalog_grid && !shown.is_empty() {
            let mut cards = Vec::new();
            for i in shown.iter().copied() {
                let (sample, downloads) = &CATALOG[i];
                let tag = sample.tag;
                let title = self.word(sample.title, sample.name);
                let running = matches!(self.work.status, Status::Running(_));
                cards.push(
                    v_flex()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(p.line)
                        .bg(p.panel)
                        .overflow_hidden()
                        .child(
                            div()
                                .w_full()
                                .h(px(110.))
                                .bg(p.panel2)
                                .border_b_1()
                                .border_color(p.line)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(32.))
                                .text_color(p.ink3)
                                .child(title.chars().next().unwrap_or_default().to_string()),
                        )
                        .child(
                            v_flex()
                                .p(px(10.))
                                .gap(px(6.))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_weight(widgets::W650)
                                                .text_size(px(13.))
                                                .child(title),
                                        )
                                        .child(self.desc(p, self.tag_name(tag))),
                                )
                                .child(self.desc(
                                    p,
                                    format!(
                                        "TrovePal · {} {downloads}",
                                        self.word("示例下载", "Downloads")
                                    ),
                                ))
                                .child(self.action(
                                    p,
                                    SharedString::from(format!("grid-install-{}", sample.id)),
                                    if self.install_library().contains(sample.id) {
                                        self.word("已模拟安装", "Installed")
                                    } else {
                                        self.word("模拟下载", "Download")
                                    },
                                    running,
                                    move |this, _, cx| {
                                        this.work.online_selection = i;
                                        this.work.catalog_detail = true;
                                        this.start_mock(true, cx);
                                    },
                                    cx,
                                )),
                        ),
                );
            }
            v_flex()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(div().w_full().grid().grid_cols(3).gap(px(12.)).children(cards))
                .into_any_element()
        } else {
            let list_el = shared_ui::list_panel_frame(p, "catalog-list-panel")
                .child(shared_ui::mods_list_count(
                    p,
                    format!("{} {} {}", self.word("共", "Total"), shown.len(), self.word("个模组", "mods")),
                ))
                .child(rows);
            let inspector = (self.work.catalog_detail && !shown.is_empty()).then(|| {
                let idx = self.work.online_selection.min(CATALOG.len().saturating_sub(1));
                let (sample, downloads) = &CATALOG[idx];
                let title = self.word(sample.title, sample.name).to_owned();
                let installed = self.install_library().contains(sample.id);
                let running = matches!(self.work.status, Status::Running(_));
                let preview = div()
                    .w_full()
                    .h(px(160.))
                    .rounded(p.radius_sm())
                    .border_1()
                    .border_color(p.line)
                    .bg(p.panel2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(42.))
                    .text_color(p.ink3)
                    .child(title.chars().next().unwrap_or_default().to_string())
                    .into_any_element();
                let meta = format!(
                    "TrovePal · {} · {} {downloads} · {}",
                    self.tag_name(sample.tag),
                    self.word("总下载", "Total"),
                    sample.version
                );
                let desc = shared_ui::scroll_desc_box(
                    p,
                    "cat-desc-scroll",
                    "cat-desc-sb",
                    &self.work.catalog_desc_scroll,
                    110.,
                    self.word(
                        "这是一个浏览器演示用的示例模组。点击下方按钮将在内存中模拟下载并导入当前游戏目标，不会访问网络或修改本地文件。",
                        "A sample mod for the browser demo. Clicking download simulates importing into the active target in memory only.",
                    )
                    .to_owned(),
                )
                .into_any_element();
                let close_btn = div()
                    .id("cat-detail-close")
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(p.ink3)
                    .hover(|s| s.text_color(p.ink))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.work.catalog_detail = false;
                        cx.notify();
                    }))
                    .child(format!("{} ×", self.word("收起", "Close")))
                    .into_any_element();
                let action_label = if installed {
                    self.word("在模组管理中查看", "View in mod manager").to_owned()
                } else {
                    format!(
                        "{} {}",
                        self.word("下载并导入", "Download & import into"),
                        self.target_name()
                    )
                };
                let sample_title_for_nav = self.word(sample.title, sample.name);
                let primary_btn = widgets::button("cat-inspector-install")
                    .primary()
                    .icon(if installed { "arrowRight" } else { "download" })
                    .label(action_label)
                    .disabled(running)
                    .render(p)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if installed {
                            this.target = this.work.install_target;
                            this.clear_filters(window, cx);
                            this.detail = None;
                            this.search.update(cx, |input, cx| {
                                input.set_value(sample_title_for_nav, window, cx)
                            });
                            this.go(Page::Mods, cx);
                        } else {
                            this.start_mock(true, cx);
                        }
                    }));
                let open_ext = widgets::button("cat-inspector-ext")
                    .small()
                    .icon("external")
                    .label(self.word("打开 Trovesaurus", "Open Trovesaurus"))
                    .disabled(true)
                    .render(p);
                let actions = v_flex()
                    .w_full()
                    .gap(px(6.))
                    .child(primary_btn)
                    .child(open_ext)
                    .into_any_element();
                shared_ui::mod_detail_strip(
                    p,
                    preview,
                    title,
                    meta,
                    "cat-close-wrap",
                    close_btn,
                    Some(desc),
                    None,
                    actions,
                )
            });
            h_flex()
                .w_full()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .gap(px(10.))
                .child(v_flex().flex_1().min_w_0().min_h_0().h_full().child(list_el))
                .when_some(inspector, |el, panel| el.child(panel))
                .into_any_element()
        };
        shared_ui::list_page_frame(p, "catalog-page")
            .child(self.content_header(p, cx))
            .child(toolbar)
            .child(body_panel)
            .into_any_element()
    }

    pub(super) fn about_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let brand_actions = vec![
            widgets::button("open-home")
                .small()
                .primary()
                .icon("globe")
                .label(self.word("访问主页", "Website"))
                .disabled(true)
                .render(p)
                .into_any_element(),
            widgets::button("open-release")
                .small()
                .icon("download")
                .label(self.word("软件下载页", "Download page"))
                .disabled(true)
                .render(p)
                .into_any_element(),
            widgets::button("open-github-repo")
                .small()
                .icon("github")
                .label(self.word("GitHub 仓库", "GitHub Repo"))
                .disabled(true)
                .render(p)
                .into_any_element(),
            widgets::button("open-feedback")
                .small()
                .kind(widgets::BtnKind::Quiet)
                .icon("infoCircle")
                .label(self.word("问题反馈", "Feedback"))
                .disabled(true)
                .render(p)
                .into_any_element(),
        ];
        let socials = [
            ("qq1", self.word("QQ 一群", "QQ Group 1"), "qq", 0x12B7F5),
            ("qq2", self.word("QQ 二群", "QQ Group 2"), "qq", 0x12B7F5),
            ("bilibili", self.word("B站主页", "Bilibili"), "bilibili", 0x00AEEC),
            ("afdian", self.word("爱发电", "Afdian"), "afdian", 0x946CE6),
        ]
        .into_iter()
        .map(|(id, label, icon, color)| {
            crate::views::about::social_pill(
                p,
                crate::views::about::SocialItem {
                    id,
                    label,
                    icon,
                    color,
                },
                false,
            )
            .into_any_element()
        })
        .collect();
        let brand = crate::views::about::brand_card(
            p,
            "v1.2.0",
            self.word(
                "Trove 汉化工具箱 · 浏览器演示",
                "Trove localization toolbox · Browser demo",
            ),
            brand_actions,
            socials,
        );

        let running = matches!(self.work.status, Status::Running(_));
        let tone = match self.work.status {
            Status::Success => p.good_text,
            Status::Failed => p.bad_text,
            Status::Running(_) => p.sky,
            _ => p.ink3,
        };
        let chips = [
            ("auto", self.word("自动", "Auto")),
            ("server", self.word("TrovePal", "TrovePal")),
            ("github", self.word("GitHub", "GitHub")),
        ]
        .into_iter()
        .map(|(ch, label)| {
            let active = self.work.update_channel == ch;
            crate::views::about::channel_chip(p, format!("upd-ch-{ch}"), label, active)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.work.update_channel == ch {
                        return;
                    }
                    this.work.update_channel = ch;
                    cx.notify();
                }))
                .into_any_element()
        })
        .collect();
        let ch_row = crate::views::about::channel_row(
            p,
            self.word("更新渠道", "Update channel"),
            chips,
            div()
                .text_size(px(11.))
                .text_color(p.ink3)
                .child("GitHub Releases ↗")
                .into_any_element(),
        );
        let progress_pct = match self.work.status {
            Status::Running(n) => Some(f64::from(n)),
            _ => None,
        };
        let update_card = crate::views::about::update_card(
            p,
            self.word("应用更新", "Application update"),
            self.status_label(),
            tone,
            self.simulation_actions(p, cx, false),
            ch_row,
            progress_pct,
        );
        let _ = running;

        let lic_items = [
            ("gpui-kit", "Apache-2.0"),
            ("wasm-bindgen", "MIT OR Apache-2.0"),
            ("Noto Sans", "SIL OFL 1.1"),
            ("reqwest", "MIT OR Apache-2.0"),
            ("sha2", "MIT OR Apache-2.0"),
            ("minisign-verify", "MIT"),
            ("winreg", "MIT"),
            ("windows-sys", "MIT OR Apache-2.0"),
            ("zip", "MIT"),
            ("sevenz-rust", "MIT"),
            ("image", "MIT"),
            ("JPEXS (FFDec)", "LGPL-3.0"),
        ];
        let mut grid = v_flex().w_full().mt(px(12.)).gap(px(4.));
        for chunk in lic_items.chunks(3) {
            let mut line = h_flex().w_full().gap(px(12.));
            for &(name, license) in chunk {
                let (row, name_el) = crate::views::about::license_cell(
                    p,
                    crate::views::about::LicenseItem { name, license },
                    false,
                );
                line = line.child(
                    row.child(name_el).child(
                        div()
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(license),
                    ),
                );
            }
            grid = grid.child(line);
        }
        let licenses = crate::views::about::licenses_card(
            p,
            self.word("开源许可", "Open-source licenses"),
            self.word(
                "TrovePal Tools 使用以下开源组件",
                "Open-source components used by TrovePal Tools",
            ),
            self.word(
                "桌面端与网页演示共享同一套界面视图层；演示仅在内存中模拟操作。",
                "Desktop and browser demo share the same UI view layer; actions run in memory only.",
            ),
            grid,
            self.word("以上组件均遵循各自的开源许可协议。", "Each component is governed by its respective open-source license."),
            self.word("网页演示不收集任何数据，也不访问本机文件或生产接口。", "The browser demo collects no data and does not access local files or production APIs."),
        );
        v_flex()
            .gap_3()
            .child(brand)
            .child(update_card)
            .child(licenses)
    }
    fn work_title(&self) -> String {
        self.word("Glyph 启动（模拟）", "Glyph launch (simulated)")
            .into()
    }
}
