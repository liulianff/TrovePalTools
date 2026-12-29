//! 主页的游戏语言列与字体列（内嵌可滚动列表）。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 语言列（mygo langColumn：当前置顶；空文件夹可删；切换走游戏运行门）。
    pub(super) fn lang_column(&self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::Stateful<Div> {
        let mut langs = self.langs.clone();
        langs.sort_by(|a, b| b.current.cmp(&a.current).then_with(|| a.name.cmp(&b.name)));
        let active = langs
            .iter()
            .find(|l| l.current)
            .map(|l| {
                if l.display_name.is_empty() {
                    l.name.clone()
                } else {
                    l.display_name.clone()
                }
            })
            .unwrap_or_else(|| i18n::t("common.notDetected"));

        let rows: Vec<AnyElement> = if self.langs.is_empty() {
            vec![self
                .opt_empty(p, i18n::t("common.loading"))
                .into_any_element()]
        } else {
            langs
                .iter()
                .map(|l| {
                    let name = if l.display_name.is_empty() {
                        l.name.clone()
                    } else {
                        l.display_name.clone()
                    };
                    let can_pick = !l.current && !l.empty && !self.busy;
                    let tip = if l.current {
                        i18n::t("common.inUse")
                    } else if l.empty {
                        i18n::t("main.langEmptyBadge")
                    } else {
                        format!("{} · {}", name, i18n::t("main.langSwitchBtn"))
                    };
                    let code = l.name.clone();
                    let pick_name = l.name.clone();
                    let (rb, rbd, rbg) = p.tone_colors(Tone::Ruby);
                    let body = h_flex()
                        .items_center()
                        .min_w_0()
                        .child(self.opt_radio(p, l.current))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(name),
                        )
                        .child(
                            div()
                                .font_family(widgets::MONO_FONT)
                                .text_size(px(10.5))
                                .text_color(p.ink3)
                                .whitespace_nowrap()
                                .flex_none()
                                .child(code),
                        )
                        .when(l.empty, |el| {
                            el.child(widgets::badge(
                                p,
                                i18n::t("main.langEmptyBadge"),
                                rb,
                                rbd,
                                rbg,
                                false,
                                true,
                            ))
                        })
                        .when(l.current, |el| {
                            el.child(self.opt_state(p, i18n::t("common.inUse")))
                        });
                    let trailing = if l.empty {
                        let del = l.name.clone();
                        Some(self.opt_delete(
                            p,
                            &format!("lang-{}", l.name),
                            i18n::t("common.delete"),
                            move |this, cx| this.delete_empty_language(del.clone(), cx),
                            cx,
                        ))
                    } else {
                        None
                    };
                    let pick = pick_name.clone();
                    self.opt_row(
                        p,
                        &format!("lang-{}", l.name),
                        l.current,
                        can_pick,
                        tip,
                        body,
                        trailing,
                        move |this, cx| {
                            let n = pick.clone();
                            this.run_if_game_closed(
                                "gamerun.actionLanguage",
                                Box::new(move |this, cx| this.switch_language(n.clone(), cx)),
                                cx,
                            );
                        },
                        cx,
                    )
                    .into_any_element()
                })
                .collect()
        };
        self.opt_column(
            p,
            "lang-col",
            self.opt_head(p, "globe", i18n::t("main.langRow"), active, false),
            rows,
        )
    }

    /// 字体列（mygo fontColumn：当前字体 + 导入钮；行 = 字形方块 + 名称 + 动作）。
    pub(super) fn font_column(&self, p: &Palette, cx: &mut Context<Self>) -> gpui_kit::Stateful<Div> {
        let current = self
            .fonts
            .as_ref()
            .map(|f| f.current.clone())
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| i18n::t("common.notInstalled"));

        // 行模型（mygo fontRows：内置 15 个 + 已导入；启用置顶）
        struct FontRow {
            key: String,
            label: String,
            file: String,
            installed: bool,
            active: bool,
            imported: bool,
            is_default: bool,
        }
        let mut rows_model: Vec<FontRow> = Vec::new();
        if let Some(f) = self.fonts.as_ref() {
            for bf in &f.built_in {
                let local = f.local.iter().find(|l| l.built_in == bf.label);
                rows_model.push(FontRow {
                    key: bf.file.clone(),
                    label: bf.label.clone(),
                    file: bf.file.clone(),
                    installed: local.is_some(),
                    active: local.map(|l| l.active).unwrap_or(false),
                    imported: false,
                    is_default: bf.file.contains("HarmonyOS_Sans_SC_Medium"),
                });
            }
            for l in &f.local {
                if l.built_in.is_empty() {
                    rows_model.push(FontRow {
                        key: l.file.clone(),
                        label: l.file.trim_end_matches(".ttf").to_string(),
                        file: l.file.clone(),
                        installed: true,
                        active: l.active,
                        imported: true,
                        is_default: false,
                    });
                }
            }
        }
        rows_model.sort_by_key(|r| std::cmp::Reverse(r.active));

        let head = self
            .opt_head(p, "type", i18n::t("main.fontRow"), current, true)
            .child(widgets::icon_button(
                p,
                "font-import",
                "upload",
                crate::pages::t_or("main.fontImport", "导入字体"),
                self.busy,
                |this, _w, cx| this.import_font_via_dialog(cx),
                cx,
            ));

        let rows: Vec<AnyElement> = if self.fonts.is_none() {
            vec![self
                .opt_empty(p, i18n::t("common.loading"))
                .into_any_element()]
        } else {
            rows_model
                .iter()
                .map(|r| {
                    let tip = if r.imported {
                        i18n::t("main.importedTip")
                    } else {
                        r.label.clone()
                    };
                    // 字形方块：已下载字体用其自身渲染首字（family 已注册进文本系统）
                    let glyph: AnyElement = if let Some(family) =
                        self.font_families.get(&r.file).cloned()
                    {
                        div()
                            .size(px(20.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .font_family(family)
                            .text_size(px(15.))
                            .text_color(p.ink)
                            .child("字")
                            .into_any_element()
                    } else {
                        div()
                            .size(px(20.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .bg(p.panel2)
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .child(
                                r.label
                                    .chars()
                                    .next()
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "T".into()),
                            )
                            .into_any_element()
                    };
                    let (bbg, bbd, bbgd) = p.tone_colors(Tone::Brand);
                    let body = h_flex()
                        .items_center()
                        .min_w_0()
                        .child(self.opt_radio(p, r.active))
                        .child(glyph)
                        .child(
                            div()
                                .text_size(px(12.5))
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(r.label.clone()),
                        )
                        .when(r.is_default, |el| {
                            el.child(widgets::badge(
                                p,
                                i18n::t("main.fontDefault"),
                                bbg,
                                bbd,
                                bbgd,
                                false,
                                true,
                            ))
                        })
                        .when(r.imported, |el| {
                            el.child(
                                div()
                                    .text_size(px(10.))
                                    .text_color(p.ink3)
                                    .flex_none()
                                    .child(i18n::t("main.importedTip")),
                            )
                        })
                        .child(div().flex_1())
                        .when(r.active, |el| {
                            el.child(self.opt_state(p, i18n::t("common.inUse")))
                        })
                        .when(!r.active && r.installed, |el| {
                            el.child(self.opt_state(p, i18n::t("common.enable")))
                        })
                        .when(!r.installed, |el| {
                            el.child(self.opt_state(p, i18n::t("common.download")))
                        });

                    let trailing = if r.installed && !r.active {
                        let del_file = r.file.clone();
                        Some(self.opt_delete(
                            p,
                            &format!("font-{}", r.key),
                            i18n::t("main.fontDelete"),
                            move |this, cx| this.ask_delete_font(del_file.clone(), cx),
                            cx,
                        ))
                    } else {
                        None
                    };

                    // 行点击：未下载→下载；已下载未启用→游戏运行门 + 启用
                    let file = r.file.clone();
                    let label = r.label.clone();
                    let installed = r.installed;
                    let active = r.active;
                    self.opt_row(
                        p,
                        &format!("font-{}", r.key),
                        r.active,
                        !active && !self.busy,
                        tip,
                        body,
                        trailing,
                        move |this, cx| {
                            if active {
                                return;
                            }
                            if !installed {
                                let f = file.clone();
                                let l = label.clone();
                                // 未下载 = 需要联网取文件，先确认再下载（避免误点直接落盘）
                                this.ask_confirm(
                                    i18n::t("main.fontDownloadTitle"),
                                    i18n::tf("main.fontDownloadConfirm", std::slice::from_ref(&l)),
                                    i18n::t("common.download"),
                                    false,
                                    Box::new(move |this, cx| {
                                        let f = f.clone();
                                        let l = l.clone();
                                        this.spawn_action(cx, move |svc| {
                                            svc.download_font(&f)?;
                                            Ok(i18n::tf("main.fontDownloadedOk", std::slice::from_ref(&l)))
                                        });
                                    }),
                                    cx,
                                );
                            } else {
                                let f = file.clone();
                                let l = label.clone();
                                this.run_if_game_closed(
                                    "gamerun.actionFont",
                                    Box::new(move |this, cx| {
                                        let f = f.clone();
                                        let l = l.clone();
                                        this.spawn_action(cx, move |svc| {
                                            svc.activate_font(&f)?;
                                            Ok(i18n::tf("main.fontEnabledOk", std::slice::from_ref(&l)))
                                        });
                                    }),
                                    cx,
                                );
                            }
                        },
                        cx,
                    )
                    .into_any_element()
                })
                .collect()
        };
        self.opt_column(p, "font-col", head, rows)
    }
}
