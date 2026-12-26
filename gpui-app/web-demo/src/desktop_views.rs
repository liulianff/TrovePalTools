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
                    self.action(
                        p,
                        "launch-settings",
                        self.word("加速设置", "Network settings"),
                        false,
                        |this, _, cx| {
                            this.work.settings_tab = "accel";
                            this.go(Page::Settings, cx);
                        },
                        cx,
                    )
                    .into_any_element(),
                ),
            ),
            Page::Settings => (
                self.word(
                    "调整界面、游戏目标、路径与启动项。",
                    "Appearance, game target, paths, and startup.",
                ),
                Some(
                    self.action(
                        p,
                        "settings-back",
                        self.word("返回", "Back"),
                        false,
                        |this, _, cx| this.go(Page::Main, cx),
                        cx,
                    )
                    .into_any_element(),
                ),
            ),
            Page::Online => (
                self.word(
                    "浏览示例模组并体验下载流程。",
                    "Browse sample mods and preview installation.",
                ),
                Some(
                    self.action(
                        p,
                        "catalog-reset",
                        self.word("刷新目录", "Refresh catalog"),
                        matches!(self.work.status, Status::Running(_)),
                        |this, w, cx| {
                            this.work.online_empty = false;
                            this.work.catalog_tag = "all";
                            this.work.status = Status::Idle;
                            this.catalog_search
                                .update(cx, |input, cx| input.set_value("", w, cx));
                            cx.notify();
                        },
                        cx,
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
        let target = shared_ui::target_card_frame(p)
            .h(px(56.))
            .child(
                self.tile(p, "target")
                    .size(px(26.))
                    .when(p.is_prism(), |r| {
                        r.bg(p.tint_sun).border_2().border_color(p.line2)
                    }),
            )
            .child(
                v_flex()
                    .gap(px(1.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.ink2)
                            .font_weight(widgets::W600)
                            .child(self.word("安装目标", "Installation target")),
                    )
                    .child(self.desc(
                        p,
                        self.word(
                            "语言、字体与更新都会作用于所选目标",
                            "Language, fonts, and updates apply to this sample target.",
                        ),
                    )),
            )
            .child(self.target_tabs(p, cx));
        let hero = self.translation_hero(p, cx);
        v_flex()
            .gap(px(if p.is_prism() { 12. } else { 10. }))
            .child(target)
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
                    .pl(px(10.))
                    .pr(px(20.))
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
                    .when(font, |row| row.child(small(code).w(px(16.))))
                    .child(div().min_w_0().truncate().child(name))
                    .when(!font, |row| row.child(small(code)))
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
                    .pl(px(6.))
                    .pr(px(30.))
                    .border_t_1()
                    .border_dashed()
                    .border_color(if prism { p.line_soft } else { p.line2 })
                    .children(rows),
            )
    }
    pub(super) fn settings_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let tabs = widgets::segmented(
            p,
            "settings-tabs",
            vec![
                widgets::seg_opt("general", self.word("常规", "General")),
                widgets::seg_opt("accel", self.word("网络加速", "Network")),
                widgets::seg_opt("look", self.word("外观与语言", "Appearance")),
                widgets::seg_opt("install", self.word("安装目标", "Installation")),
                widgets::seg_opt("data", self.word("用户数据", "Data")),
            ],
            self.work.settings_tab,
            false,
            |this, id, _, cx| {
                this.work.settings_tab = id;
                cx.notify();
            },
            cx,
        );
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
                let skin = widgets::segmented(
                    p,
                    "skin",
                    vec![
                        widgets::seg_opt("refined", self.word("默认风格", "Refined")),
                        widgets::seg_opt("prism", self.word("贴纸风格", "Prism")),
                    ],
                    self.skin.as_str(),
                    false,
                    |this, id, _, cx| {
                        this.skin = Skin::parse(id);
                        theme::apply(cx, this.skin, this.dark);
                        cx.notify();
                    },
                    cx,
                );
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
                        .child(shared_ui::set_line(
                            p,
                            "set-skin",
                            self.word("界面皮肤", "Interface skin").into(),
                            sample.into(),
                            skin.into_any_element(),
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
                                    theme::apply(cx, this.skin, on);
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
        v_flex().gap_3().child(h_flex().child(tabs)).child(view)
    }

    pub(super) fn launch_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_3()
            .child(
                self.group(
                    p,
                    "spark",
                    self.word("游戏启动", "Game launch"),
                    v_flex()
                        .child(shared_ui::set_line(
                            p,
                            "launch-row",
                            self.work_title(),
                            self.launch_choice(),
                            h_flex()
                                .gap_2()
                                .child(self.action(
                                    p,
                                    "launch-location",
                                    self.word("切换示例位置", "Cycle sample location"),
                                    false,
                                    |this, _, cx| {
                                        this.work.example_location ^= 1;
                                        this.work.status = Status::Idle;
                                        cx.notify();
                                    },
                                    cx,
                                ))
                                .child(self.action(
                                    p,
                                    "launch-option",
                                    self.word("切换启动项", "Cycle launch option"),
                                    false,
                                    |this, _, cx| {
                                        this.work.launch_selection ^= 1;
                                        this.work.status = Status::Idle;
                                        cx.notify();
                                    },
                                    cx,
                                ))
                                .child(self.action(
                                    p,
                                    "launch-simulate",
                                    self.word("模拟启动", "Simulate launch"),
                                    false,
                                    |this, _, cx| {
                                        this.work.status = Status::Success;
                                        cx.notify();
                                    },
                                    cx,
                                ))
                                .into_any_element(),
                        ))
                        .child(self.desc(p, self.status_label()).py_2()),
                ),
            )
            .child(
                self.group(
                    p,
                    "refresh",
                    self.word("网络加速", "Network acceleration"),
                    v_flex().child(shared_ui::set_line(
                        p,
                        "launch-network",
                        self.word("加速服务", "Acceleration service").into(),
                        self.word("不会运行本机服务。", "No local service is started.")
                            .into(),
                        self.action(
                            p,
                            "launch-accel",
                            self.word("设置", "Settings"),
                            false,
                            |this, _, cx| {
                                this.work.settings_tab = "accel";
                                this.go(Page::Settings, cx);
                            },
                            cx,
                        )
                        .into_any_element(),
                    )),
                ),
            )
            .child(
                self.group(
                    p,
                    "target",
                    self.word("当前目标", "Current target"),
                    v_flex().child(shared_ui::set_line(
                        p,
                        "launch-target-label",
                        self.target_name().into(),
                        "<sample>/Trove/Live".into(),
                        self.action(
                            p,
                            "launch-install",
                            self.word("安装设置", "Installation settings"),
                            false,
                            |this, _, cx| {
                                this.work.settings_tab = "install";
                                this.go(Page::Settings, cx);
                            },
                            cx,
                        )
                        .into_any_element(),
                    )),
                ),
            )
            .child(
                self.group(
                    p,
                    "accounts",
                    self.word("账号注册与社区", "Accounts and community"),
                    v_flex()
                        .py_2()
                        .gap_2()
                        .child(self.desc(
                            p,
                            self.word(
                                "网页演示不发起登录或打开第三方页面。",
                                "The demo does not initiate sign-in or open third-party pages.",
                            ),
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .children(["Glyph", "Trove", "Trovesaurus"].map(|name| {
                                    widgets::button(name)
                                        .small()
                                        .icon("external")
                                        .label(name)
                                        .disabled(true)
                                        .render(p)
                                })),
                        ),
                ),
            )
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
            let active = self.work.online_selection == i && self.work.catalog_detail;
            let running = matches!(self.work.status, Status::Running(_));
            rows = rows.child(
                shared_ui::mod_row(p, ("catalog-row", i).into(), true, false, false, 96.)
                    .justify_center()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(88.))
                                    .h(px(64.))
                                    .flex_none()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(p.line2)
                                    .bg(p.panel2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(21.))
                                    .text_color(p.ink3)
                                    .child(title.chars().next().unwrap_or_default().to_string()),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1()
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap_2()
                                            .child(div().font_weight(widgets::W650).child(title))
                                            .child(self.desc(p, self.tag_name(tag))),
                                    )
                                    .child(self.desc(
                                        p,
                                        format!(
                                            "TrovePal · {} {downloads}",
                                            self.word("示例下载", "Sample downloads")
                                        ),
                                    )),
                            )
                            .child(
                                v_flex()
                                    .items_end()
                                    .gap(px(5.))
                                    .child(self.action(
                                        p,
                                        SharedString::from(format!("install-{}", sample.id)),
                                        if self.install_library().contains(sample.id) {
                                            self.word("已模拟安装", "Installed (demo)")
                                        } else {
                                            self.word("模拟下载", "Simulate download")
                                        },
                                        running,
                                        move |this, _, cx| {
                                            this.work.online_selection = i;
                                            this.work.catalog_detail = true;
                                            this.start_mock(true, cx);
                                        },
                                        cx,
                                    ))
                                    .child(self.action(
                                        p,
                                        SharedString::from(format!("details-{}", sample.id)),
                                        if active {
                                            self.word("收起", "Collapse")
                                        } else {
                                            self.word("详情", "Details")
                                        },
                                        running,
                                        move |this, _, cx| {
                                            this.work.online_selection = i;
                                            this.work.catalog_detail = !active;
                                            this.work.status = Status::Idle;
                                            cx.notify();
                                        },
                                        cx,
                                    )),
                            ),
                    )
                    .when(active, |el| {
                        el.child(self.operation_card(p, title, true, cx).mt(px(6.)))
                    }),
            );
        }
        shared_ui::list_page_frame(p, "catalog-page")
            .child(self.content_header(p, cx))
            .child(toolbar)
            .child(
                shared_ui::list_panel_frame(p, "catalog-list-panel")
                    .child(shared_ui::mods_list_count(
                        p,
                        format!("{} {}", self.word("示例模组", "Sample mods"), shown.len()),
                    ))
                    .child(rows),
            )
            .into_any_element()
    }

    pub(super) fn about_content(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let brand = shared_ui::panel(p, 20., 4.)
            .py(px(22.))
            .px(px(24.))
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(15.))
                    .child(gpui_kit::img("brand.png").size(px(if p.is_prism() {
                        64.
                    } else {
                        42.
                    })))
                    .child(
                        v_flex()
                            .gap_1()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(if p.is_prism() { 25. } else { 18. }))
                                    .font_weight(widgets::W800)
                                    .child("TrovePal Tools"),
                            )
                            .child(self.desc(
                                p,
                                self.word(
                                    "Trove 汉化工具箱 · 浏览器演示",
                                    "Trove localization toolbox · Browser demo",
                                ),
                            )),
                    )
                    .child(widgets::badge(
                        p,
                        format!("WASM v{}", env!("CARGO_PKG_VERSION")),
                        p.accent_text,
                        p.line,
                        p.input,
                        false,
                        false,
                    )),
            );
        let licenses = shared_ui::panel(p, 20., 4.)
            .py(px(12.))
            .px(px(14.))
            .gap_2()
            .child(widgets::section_title(
                p,
                "info",
                self.word("开源许可", "Open-source licenses"),
            ))
            .child(self.desc(
                p,
                self.word(
                    "下列组件用于本网页演示。",
                    "Components used by the browser demo.",
                ),
            ))
            .child(
                h_flex().gap_3().children(
                    [
                        ("gpui-kit", "Apache-2.0"),
                        ("wasm-bindgen", "MIT OR Apache-2.0"),
                        ("Noto Sans", "SIL OFL 1.1"),
                    ]
                    .map(|(name, license)| {
                        v_flex()
                            .flex_1()
                            .p_2()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(p.line)
                            .child(div().font_weight(widgets::W600).child(name))
                            .child(self.desc(p, license))
                    }),
                ),
            );
        v_flex()
            .gap_3()
            .child(brand)
            .child(self.operation_card(p, self.word("应用更新", "Application update"), false, cx))
            .child(licenses)
    }
    fn work_title(&self) -> String {
        self.word("Glyph 启动（模拟）", "Glyph launch (simulated)")
            .into()
    }
}
