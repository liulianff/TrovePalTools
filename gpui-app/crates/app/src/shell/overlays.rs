//! 集中式浮层渲染、Esc 分层关闭、大图/字体预览与诊断日志查看器。

use super::*;

impl AppShell {
    /// 集中渲染全部应用级浮层（按从底到顶的视觉层级顺序），与 `close_top_overlay` 的 Esc 层级对齐。
    pub(super) fn render_overlays(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<gpui_kit::AnyElement> {
        let mut out = Vec::new();
        if self.preview.is_some() {
            out.push(self.preview_overlay(cx).into_any_element());
        }
        if self.target_menu_open {
            out.push(self.overlay_target_menu(cx).into_any_element());
        }
        if self.picker_open {
            out.push(self.overlay_hsv_picker(window, cx).into_any_element());
        }
        if self.pending_font.is_some() {
            out.push(self.font_choice_overlay(cx).into_any_element());
        }
        // 弹窗按优先级：选择游戏目录 > 首启门 > 确认类 > 更新提示 > 退出确认
        if self.choose_open {
            out.push(self.overlay_choose_target(cx).into_any_element());
        }
        if self.gate.open {
            out.push(self.overlay_gate(window, cx).into_any_element());
        }
        if self.game_ask.is_some() {
            out.push(self.overlay_game_ask(cx).into_any_element());
        }
        if self.game_run.is_some() {
            out.push(self.overlay_game_run(cx).into_any_element());
        }
        if self.update_wait.is_some() {
            out.push(self.overlay_game_wait(cx).into_any_element());
        }
        if self.confirm.is_some() {
            out.push(self.overlay_confirm(cx).into_any_element());
        }
        if self.info_ask.is_some() {
            out.push(self.overlay_info(cx));
        }
        if self.update_ask.is_some() {
            out.push(self.overlay_update(cx).into_any_element());
        }
        // 模组配置编辑器/管理器：盖在确认类之上
        if self.cfg_edit.is_some() {
            out.push(self.overlay_cfg_edit(window, cx).into_any_element());
        }
        if self.cfg_mgr_open {
            out.push(self.overlay_cfg_manager(cx).into_any_element());
        }
        if self.diag_open {
            out.push(self.overlay_diag_log(cx));
        }
        if self.log_open {
            out.push(self.overlay_log(cx));
        }
        if self.quit_open {
            out.push(self.overlay_quit(cx).into_any_element());
        }
        if self.font_preview.is_some() {
            out.push(self.overlay_font_preview(cx).into_any_element());
        }
        out
    }

    pub(crate) fn close_top_overlay(&mut self, cx: &mut Context<Self>) {
        if self.picker_open {
            self.picker_open = false;
            self.picker_drag = 0;
            cx.notify();
            return;
        }
        if self.target_menu_open {
            self.target_menu_open = false;
            cx.notify();
            return;
        }
        if self.catalog.downloads_open {
            self.catalog.downloads_open = false;
            cx.notify();
            return;
        }
        if self.mods_expanded.take().is_some() || self.catalog.expanded_id.take().is_some() {
            self.mods_inspector_preview = None;
            cx.notify();
            return;
        }
        if self.cfg_edit.take().is_some() {
            cx.notify();
            return;
        }
        if self.cfg_mgr_open {
            self.cfg_mgr_open = false;
            cx.notify();
            return;
        }
        let mut changed = false;
        if self.mod_conflict_ask.take().is_some()
            || self.mod_delete_ask.take().is_some()
            || self.preview.take().is_some()
            || self.confirm.take().is_some()
            || self.info_ask.take().is_some()
            || {
                // 强制更新弹窗不允许 Esc 关闭(不更新不能用)
                let forced = matches!(self.update_ask.as_ref(), Some(a) if a.forced);
                !forced && self.update_ask.take().is_some()
            }
        {
            changed = true;
        }
        if self.quit_open {
            self.quit_open = false;
            changed = true;
        }
        // 诊断日志查看器是最底层浮层：其它确认框开着时 Esc 先关它们。
        if self.diag_open {
            self.diag_open = false;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// 打开程序内「错误日志」查看器。
    pub(crate) fn open_diag_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_diag_log(window, cx);
        self.diag_open = true;
        cx.notify();
    }

    /// 重新读整个日志并重建只读文本（查看器里的「刷新」）。
    ///
    /// 用只读 `Textarea` 而不是 `TextView`：后者会把 450KB 全文同步排版，
    /// 打开日志会让窗口卡到「未响应」；输入控件走 rope/可视区排版，并且
    /// 只读模式官方保证「可聚焦、可选中、可复制」。
    pub(crate) fn refresh_diag_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diag_full = trovepal_core::diag::dump();
        self.diag_line_count = self.diag_full.lines().count();
        if self.diag_full.is_empty() {
            self.diag_ta = None;
        } else {
            let text = self.diag_full.clone();
            let theme = cx.theme().clone();
            let p = crate::theme::palette(
                crate::theme::active_skin(),
                theme.mode == gpui_kit::component::ThemeMode::Dark,
            );
            // 光标落到末行末尾：只读文本打开即停在最新一条错误处。
            let last_line = self.diag_full.lines().count().saturating_sub(1);
            let last_col = self
                .diag_full
                .lines()
                .last()
                .map(|l| l.chars().count())
                .unwrap_or(0);
            let state = cx.new(|cx| {
                let mut state =
                    gpui_kit::base::input::EditorState::new(window, cx).default_value(text);
                state.set_readonly(true, cx);
                state.set_soft_wrap(true, window, cx);
                // 自定义高亮器：按日志级别给整行着色（见文件末尾 LogHighlighter）。
                let colors = (p.bad, p.warn, p.ink2, p.ink3);
                state.set_highlighter_factory(
                    std::rc::Rc::new(move |lang: &str| {
                        if lang == LOG_LANG {
                            Some(
                                Box::new(LogHighlighter::new(
                                    colors.0, colors.1, colors.2, colors.3,
                                )) as Box<dyn gpui_kit::base::input::InputHighlighter>,
                            )
                        } else {
                            None
                        }
                    }),
                    cx,
                );
                state.set_highlighter(LOG_LANG, cx);
                state.set_cursor_position(
                    gpui_kit::base::input::Position::new(last_line as u32, last_col as u32),
                    window,
                    cx,
                );
                state
            });
            self.diag_ta = Some(state);
        }
        // 打开/刷新后把焦点交给只读文本：Ctrl+A 全选、Ctrl+C 复制选中内容都靠它。
        if let Some(ta) = &self.diag_ta {
            let handle = ta.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_preview(&mut self, file_name: String, cx: &mut Context<Self>) {
        if self.preview.as_ref().map(|p| p.name == file_name).unwrap_or(false) {
            return;
        }
        self.preview_request = self.preview_request.wrapping_add(1);
        let request = self.preview_request;
        let revision = self.mods_rev;
        let cache = Arc::clone(&self.preview_cache);
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let task = cx.spawn(async move |this, cx| {
            let name = file_name.clone();
            let scan_target = target.clone();
            let img = cx
                .background_executor()
                .spawn(async move {
                    let path = svc.mod_preview_path(&scan_target, &name).ok()?;
                    cache.load(&path, true)
                })
                .await;
            this.update(cx, |this, cx| {
                if request != this.preview_request || revision != this.mods_rev
                    || target != this.mods_effective_target()
                {
                    return;
                }
                if let Some((image, width, height)) = img {
                    this.preview = Some(PreviewImage {
                        name: file_name,
                        image,
                        width,
                        height,
                    });
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    pub(crate) fn load_inspector_preview(&mut self, file_name: String, cx: &mut Context<Self>) {
        if self
            .mods_inspector_preview
            .as_ref()
            .is_some_and(|(n, _)| n == &file_name)
        {
            return;
        }
        let cache = Arc::clone(&self.preview_cache);
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let revision = self.mods_rev;
        let name = file_name.clone();
        let task = cx.spawn(async move |this, cx| {
            let scan_target = target.clone();
            let img = cx
                .background_executor()
                .spawn(async move {
                    let path = svc.mod_preview_path(&scan_target, &name).ok()?;
                    cache.load(&path, true)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if revision != this.mods_rev
                    || target != this.mods_effective_target()
                    || this.mods_expanded.as_deref() != Some(file_name.as_str())
                {
                    return;
                }
                if let Some((image, _, _)) = img {
                    this.mods_inspector_preview = Some((file_name, image));
                    cx.notify();
                }
            });
        });
        self.push_task(task);
    }

    pub(crate) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_request = self.preview_request.wrapping_add(1);
        self.preview = None;
        cx.notify();
    }

    /// 语言包里有多份 ttf、无法自动匹配时，让用户挑一份。
    fn font_choice_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = self.pending_font.as_ref().expect("只在有待选字体时调用");
        let declared = c.declared.clone();
       let hint = i18n::tf("fontchoice.hint", std::slice::from_ref(&declared));
        let candidates: Vec<gpui_kit::AnyElement> = c
            .candidates
            .iter()
            .map(|f| {
                let file = f.file.clone();
                let label = if f.label.is_empty() {
                    f.file.clone()
                } else {
                    format!("{}  ({})", f.label, f.file)
                };
                Button::new(format!("fontpick-{}", f.file))
                    .w_full()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let name = file.clone();
                        this.pending_font = None;
                        this.spawn_action(cx, move |svc| {
                            svc.resolve_font_choice(&name)?;
                            Ok(i18n::t("toast.fontChoiceSaved"))
                        });
                    }))
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background.opacity(0.94))
            .occlude() // 模态:阻断下层命中(与 overlay::scrim 同理)
            .child(
                v_flex()
                    .w(px(520.))
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child(i18n::t("fontchoice.title")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
                    .children(candidates)
                    .child(
                        Button::new("fontpick-cancel")
                            .ghost()
                            .label(i18n::t("common.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_font = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn preview_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = self.preview.as_ref().expect("只在有预览时调用");
        let (name, image, w, h) = (p.name.clone(), p.image.clone(), p.width, p.height);
        let scrim = theme.background.opacity(0.94);
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(scrim)
            .occlude() // 灯箱:阻断下层命中,自身 on_click(点外关闭)不受影响
            .id("preview-scrim")
            .on_click(cx.listener(|this, _, _, cx| this.close_preview(cx)))
            .child(
                v_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w(px(w))
                            .h(px(h))
                            .rounded_lg()
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border)
                            .child(gpui_kit::img(image).size_full()),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(name),
                            )
                            .child(
                                Button::new("preview-close")
                                    .xsmall()
                                    .outline()
                                    .label(i18n::t("common.close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.close_preview(cx))),
                            ),
                    ),
            )
    }

    /// 更新提示里点「立即更新」：直接进入安装阶段（清单已经拿到）。
    /// 强制模式不关弹窗:安装期间保持遮罩(下载完自动重启)。
    fn overlay_target_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let mut menu = v_flex()
            .id("target-menu-panel")
            .occlude()
            .absolute()
            .top(px(40.))
            .left(px(206.))
            .w(px(290.))
            .p(px(5.))
            .gap(px(2.))
            .rounded(p.radius())
            .border_1()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow_lg()
            .child(
                div()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(3.))
                    .text_size(px(11.))
                    .font_weight(crate::widgets::W600)
                    .text_color(p.ink3)
                    .child(i18n::t("titlebar.selectTarget")),
            );
        for t in &self.targets {
            let active = t.id == self.cfg.active_target;
            let label = trovepal_core::gamedir::target_label_id(&t.id);
            let dir = t.dir.clone();
            let id_static: &'static str = match t.id.as_str() {
                "SteamLive" => "SteamLive",
                "SteamPTS" => "SteamPTS",
                "GlyphLive" => "GlyphLive",
                "GlyphPTS" => "GlyphPTS",
                "CustomLive" => "CustomLive",
                "CustomPTS" => "CustomPTS",
                _ => continue,
            };
            menu = menu.child(
                h_flex()
                    .id(SharedString::from(format!("target-opt-{id_static}")))
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(7.))
                    .rounded(p.radius_sm())
                    .cursor_pointer()
                    .when(active, |el| el.bg(p.accent_soft))
                    .when(!active, |el| el.hover(move |s| s.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.target_menu_open = false;
                        if this.cfg.active_target != id_static {
                            this.select_active_target(id_static, cx);
                        } else {
                            cx.notify();
                        }
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(if active {
                                        crate::widgets::W600
                                    } else {
                                        crate::widgets::W400
                                    })
                                    .text_color(if active { p.ink } else { p.ink2 })
                                    .child(label),
                            )
                            .when(!dir.is_empty(), |el| {
                                el.child(
                                    div()
                                        .font_family(crate::widgets::MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(p.ink3)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(dir),
                                )
                            }),
                    )
                    .when(active, |el| {
                        el.child(
                            crate::widgets::icon("check", true, 13.)
                                .text_color(p.accent_text),
                        )
                    }),
            );
        }

        div()
            .id("target-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.target_menu_open = false;
                    cx.notify();
                }),
            )
            .child(menu)
    }

    /// 标题栏游戏目标循环切换（保留备用）。
    #[allow(dead_code)]
    fn overlay_log(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let rows: Vec<gpui_kit::AnyElement> = if self.toast_log.is_empty() {
            vec![v_flex()
                .items_center()
                .py(px(18.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("statusbar.logEmpty")),
                )
                .into_any_element()]
        } else {
            self.toast_log
                .iter()
                .rev()
                .map(|(tone, text, at)| {
                    let color = tone.toast_color(&p);
                    let ico = match tone {
                        crate::overlay::Tone::Danger => "alert",
                        crate::overlay::Tone::Warn => "warn",
                        crate::overlay::Tone::Success => "checkCircle",
                        _ => "infoCircle",
                    };
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(8.))
                        .py(px(5.))
                        .border_b_1()
                        .border_color(p.line)
                        .child(
                            div()
                                .font_family(crate::widgets::MONO_FONT)
                                .text_size(px(11.))
                                .text_color(p.ink3)
                                .flex_none()
                                .child(at.clone()),
                        )
                        .child(
                            crate::widgets::icon(ico, true, 14.)
                                .text_color(color)
                                .mt(px(2.))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.ink)
                                .min_w_0()
                                .child(text.clone()),
                        )
                        .into_any_element()
                })
                .collect()
        };
        let panel = crate::overlay::panel(&theme, if prism { 600. } else { 560. })
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(self.overlay_head_icon(&p, "infoCircle", crate::overlay::Tone::Accent))
                    .child(crate::overlay::title(&theme, i18n::t("statusbar.logTitle")))
                    .child(div().flex_1())
                    .child(
                        crate::widgets::icon_button(&p, "log-close", "close", i18n::t("common.close"), false,
                            |this, _, cx| {
                                this.log_open = false;
                                cx.notify();
                            }, cx),
                    ),
            )
            .child(
                div()
                    .max_h(px(430.))
                    .overflow_y_scrollbar()
                    // 右侧留出滚动条条带,避免压住消息文本
                    .pr(px(14.))
                    .child(v_flex().children(rows)),
            );
        crate::overlay::mount_closable("log", &theme, panel, cx, |this, cx| {
            this.log_open = false;
            cx.notify();
        })
    }

    /// 程序内诊断日志查看器：全文、等宽、ERROR/WARN 着色，可复制/刷新。
    ///
    /// 读整个 `gpui.log`（最长 2MB、约两万行），用虚拟列表只渲染可见行；
    /// 「复制」把原文写进剪贴板，方便用户直接贴给开发者。这里不拉起外部程序。
    fn overlay_diag_log(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let path_text = trovepal_core::diag::path().display().to_string();
        let stats = i18n::tf(
            "settings.logStats",
            &[
                self.diag_line_count.to_string(),
                self.diag_full.len().div_ceil(1024).to_string(),
            ],
        );
        let body: gpui_kit::AnyElement = match &self.diag_ta {
            Some(state) => gpui_kit::component::input::Editor::new(state)
                .readonly(true)
                .appearance(false)
                .bordered(false)
                .text_size(px(11.5))
                .w_full()
                .h(px(DIAG_VIEW_H))
                .into_any_element(),
            None => v_flex()
                .w_full()
                .h(px(DIAG_VIEW_H))
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("settings.logEmpty")),
                )
                .into_any_element(),
        };
        let panel = crate::overlay::panel(&theme, if prism { 780. } else { 720. })
            .max_h(px(660.))
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(self.overlay_head_icon(&p, "alert", crate::overlay::Tone::Accent))
                    .child(crate::overlay::title(&theme, i18n::t("settings.logFile")))
                    .child(div().flex_1())
                    .child(crate::widgets::icon_button(
                        &p,
                        "diag-log-close",
                        "close",
                        i18n::t("common.close"),
                        false,
                        |this, _, cx| {
                            this.diag_open = false;
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_family(crate::widgets::MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(p.ink3)
                            .child(path_text),
                    )
                    .when(self.diag_line_count > 0, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(p.ink3)
                                .child(stats),
                        )
                    }),
            )
            .child(body)
            .child(
                crate::overlay::footer()
                    .child(
                        crate::widgets::button("diag-refresh")
                            .small()
                            .quiet()
                            .icon("refresh")
                            .label(i18n::t("settings.logRefresh"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.refresh_diag_log(window, cx)
                            })),
                    )
                    .child(
                        crate::widgets::button("diag-open-dir")
                            .small()
                            .quiet()
                            .icon("folder")
                            .label(i18n::t("settings.openLogDir"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let dir = trovepal_core::diag::dir().display().to_string();
                                this.open_path(dir, cx);
                            })),
                    ),
            );
        crate::overlay::mount_closable("diag-log", &theme, panel, cx, |this, cx| {
            this.diag_open = false;
            cx.notify();
        })
    }

    /// 文件拖入整窗提示层:压暗背景 + 8px 内缩虚线外框 + 居中导入提示卡。
    ///
    /// 画在根容器最后,盖在页面内容之上(旧版 border 画在根元素上,会被列表首行
    /// 缩略图等子元素盖住四角,出现「断层」)。虚线用 canvas 逐段画,四角连续;
    /// GPUI 无 backdrop blur,「内容虚化」用 scrim 压暗近似。
    /// 注意不加 `.occlude()`:drop 要穿透到根容器的 on_drop。
    pub(super) fn drag_overlay(&self, _window: &Window, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let chip = h_flex()
            .gap(px(14.))
            .px(px(28.))
            .py(px(18.))
            .rounded(px(if prism { 16. } else { 12. }))
            .bg(p.panel)
            .border_1()
            .border_color(p.accent.opacity(0.6))
            .when(prism, |el| {
                el.border_2()
                    .border_color(p.line2)
                    .shadow(crate::widgets::hard_shadow(&p, 4.))
            })
            .when(!prism, |el| {
                el.shadow(vec![gpui_kit::BoxShadow {
                    color: p.shadow,
                    offset: gpui_kit::point(px(0.), px(16.)),
                    blur_radius: px(36.),
                    spread_radius: px(-22.),
                    inset: false,
                }])
            })
            .child(
                div()
                    .size(px(52.))
                    .rounded(px(if prism { 14. } else { 12. }))
                    .bg(p.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .child(crate::widgets::icon("upload", !prism, 26.).text_color(p.accent)),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(crate::widgets::W650)
                    .text_color(p.ink)
                    .child(i18n::t(match self.page {
                        Page::Swf => "swf.empty",
                        Page::ModTools => "modtools.dropHint",
                        Page::LangParser => "langparser.dropHint",
                        _ => "mods.dropHint",
                    })),
            );
        v_flex()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            // 内缩 8px 的虚线外框(web outline-offset:-8px)
            .child(
                div()
                    .absolute()
                    .inset(px(8.))
                    .child(crate::widgets::dashed_outline(p.accent, 2., 7., 7.)),
            )
            .child(chip)
            .into_any_element()
    }


    pub(crate) fn preview_font(&mut self, file: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    svc.font_bytes(&file)
                        .map_err(|e| (e, crate::overlay::Tone::Danger))
                        .and_then(|bytes| {
                            let family =
                                trovepal_core::game_ttfname::family_name_from_bytes(&bytes);
                            if family.is_empty() {
                                Err((
                                    crate::pages::t_or("main.fontNoFamily", "该字体没有可用的族名"),
                                    crate::overlay::Tone::Warn,
                                ))
                            } else {
                                Ok((file, bytes, family))
                            }
                        })
                })
                .await;
            this.update(cx, |this, cx| match res {
                Err((msg, tone)) => this.push_toast(msg, tone, cx),
                Ok((file, bytes, family)) => {
                    if let Err(e) = cx
                        .text_system()
                        .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                    {
                        this.push_toast(
                            format!("注册字体失败: {e}"),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                    } else {
                        this.font_preview = Some(FontPreview { file, family });
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub(crate) fn overlay_font_preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(fp) = self.font_preview.as_ref() else {
            return div().into_any_element();
        };
        let family = gpui_kit::SharedString::from(fp.family.clone());
        let sample = crate::pages::t_or(
            "main.fontSample",
            "汉字 Ag 123 · 永和九年，岁在癸丑",
        );
        let panel = crate::overlay::panel(&theme, 460.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(crate::overlay::head(
                        &theme,
                        IconName::CaseSensitive,
                        crate::overlay::Tone::Accent,
                    ))
                    .child(crate::overlay::title(&theme, fp.family.clone())),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(fp.file.clone()),
            )
            .child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .rounded(px(8.))
                    .bg(theme.muted)
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_family(family.clone())
                            .text_color(theme.foreground)
                            .child(sample.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_family(family)
                            .text_color(theme.muted_foreground)
                            .child(sample),
                    ),
            )
            .child(
                crate::overlay::footer().child(
                    Button::new("font-preview-close")
                        .outline()
                        .label(i18n::t("common.close"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.font_preview = None;
                            cx.notify();
                        })),
                ),
            );
        crate::overlay::mount("font-preview", &theme, panel)
    }
}

// ===================== 诊断日志查看器 =====================

/// 日志可视区高度（px）。
const DIAG_VIEW_H: f32 = 430.;
/// 日志高亮语言名（对应 LogHighlighter）。
const LOG_LANG: &str = "trovepal-log";

/// 只读日志编辑器的高亮器：按行首的 `[ERROR]` / `[WARN]` / `[DEBUG]` 着色。
///
/// Base 的编辑器把「语法高亮」抽象成 [`InputHighlighter`]：应用给出有序、
/// 覆盖请求区间的样式段即可，不需要 tree-sitter。日志是纯文本，所以这里按行
/// 扫描标签，整行套一个前景色；选中、行号、只读都由编辑器自己负责。
struct LogHighlighter {
    text: String,
    error: gpui_kit::Hsla,
    warn: gpui_kit::Hsla,
    info: gpui_kit::Hsla,
    debug: gpui_kit::Hsla,
}

impl LogHighlighter {
    fn new(
        error: gpui_kit::Hsla,
        warn: gpui_kit::Hsla,
        info: gpui_kit::Hsla,
        debug: gpui_kit::Hsla,
    ) -> Self {
        Self {
            text: String::new(),
            error,
            warn,
            info,
            debug,
        }
    }

    fn style_for(&self, level: u8) -> gpui_kit::HighlightStyle {
        // ERROR 加粗 + 红、WARN 琥珀、DEBUG 灰；INFO 用正文色。
        let (color, weight) = match level {
            2 => (self.error, Some(gpui_kit::FontWeight(600.0))),
            1 => (self.warn, Some(gpui_kit::FontWeight(550.0))),
            3 => (self.debug, None),
            _ => (self.info, None),
        };
        gpui_kit::HighlightStyle {
            color: Some(color),
            font_weight: weight,
            ..Default::default()
        }
    }
}

/// 行级别：2=ERROR、1=WARN、3=DEBUG、0=其它（INFO）。
fn log_line_level(line: &str) -> u8 {
    if line.contains("[ERROR]") {
        2
    } else if line.contains("[WARN]") {
        1
    } else if line.contains("[DEBUG]") {
        3
    } else {
        0
    }
}

impl gpui_kit::base::input::InputHighlighter for LogHighlighter {
    fn language(&self) -> gpui_kit::SharedString {
        gpui_kit::SharedString::from(LOG_LANG)
    }

    fn update(
        &mut self,
        _edit: Option<gpui_kit::base::input::InputEdit>,
        text: &ropey::Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<gpui_kit::base::input::EditorState>,
    ) {
        // 只读查看器只在刷新时整篇替换，保留一份字符串即可（按字节区间着色）。
        self.text = text.to_string();
    }

    fn styles(
        &self,
        range: &std::ops::Range<usize>,
        _resolver: &dyn gpui_kit::base::input::HighlightStyleResolver,
    ) -> Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)> {
        let bytes = self.text.as_bytes();
        let len = bytes.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return Vec::new();
        }
        // 回退到包含 start 的行首（区间可能从行中间开始）。
        let mut line_start = start;
        while line_start > 0 && bytes[line_start - 1] != b'\n' {
            line_start -= 1;
        }
        let mut out = Vec::new();
        let mut cursor = start;
        let mut pos = line_start;
        while pos < end {
            let line_end = bytes[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|i| pos + i + 1)
                .unwrap_or(len);
            let seg_start = pos.max(start);
            let seg_end = line_end.min(end);
            if seg_start < seg_end {
                if cursor < seg_start {
                    out.push((cursor..seg_start, gpui_kit::HighlightStyle::default()));
                }
                // 级别按整行判断（首行即使从中间截取也读整行）。
                let full = &self.text[pos..line_end];
                let level = log_line_level(full);
                out.push((seg_start..seg_end, self.style_for(level)));
                cursor = seg_end;
            }
            pos = line_end;
        }
        if cursor < end {
            out.push((cursor..end, gpui_kit::HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(
        &self,
        _text: &ropey::Rope,
    ) -> Vec<gpui_kit::base::input::FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EscSnapshot {
    picker_open: bool,
    target_menu_open: bool,
    catalog_downloads_open: bool,
    expanded_item: bool,
    cfg_edit_open: bool,
    cfg_mgr_open: bool,
    update_forced: bool,
    update_open: bool,
    quit_open: bool,
    diag_open: bool,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscAction {
    Picker,
    TargetMenu,
    CatalogDownloads,
    ExpandedItem,
    CfgEdit,
    CfgMgr,
    LowerLayer,
    None,
}

#[cfg(test)]
fn resolve_esc_action(s: EscSnapshot) -> EscAction {
    if s.picker_open {
        EscAction::Picker
    } else if s.target_menu_open {
        EscAction::TargetMenu
    } else if s.catalog_downloads_open {
        EscAction::CatalogDownloads
    } else if s.expanded_item {
        EscAction::ExpandedItem
    } else if s.cfg_edit_open {
        EscAction::CfgEdit
    } else if s.cfg_mgr_open {
        EscAction::CfgMgr
    } else if (!s.update_forced && s.update_open) || s.quit_open || s.diag_open {
        EscAction::LowerLayer
    } else {
        EscAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> EscSnapshot {
        EscSnapshot {
            picker_open: false,
            target_menu_open: false,
            catalog_downloads_open: false,
            expanded_item: false,
            cfg_edit_open: false,
            cfg_mgr_open: false,
            update_forced: false,
            update_open: false,
            quit_open: false,
            diag_open: false,
        }
    }

    #[test]
    fn esc_closes_highest_priority_overlay_first() {
        let mut s = empty();
        s.diag_open = true;
        s.cfg_mgr_open = true;
        s.cfg_edit_open = true;
        s.picker_open = true;
        assert_eq!(resolve_esc_action(s), EscAction::Picker);
        s.picker_open = false;
        s.target_menu_open = true;
        assert_eq!(resolve_esc_action(s), EscAction::TargetMenu);
        s.target_menu_open = false;
        assert_eq!(resolve_esc_action(s), EscAction::CfgEdit);
        s.cfg_edit_open = false;
        assert_eq!(resolve_esc_action(s), EscAction::CfgMgr);
        s.cfg_mgr_open = false;
        assert_eq!(resolve_esc_action(s), EscAction::LowerLayer);
    }

    #[test]
    fn esc_refuses_forced_update_dialog() {
        let mut s = empty();
        s.update_open = true;
        s.update_forced = true;
        assert_eq!(resolve_esc_action(s), EscAction::None);
        s.update_forced = false;
        assert_eq!(resolve_esc_action(s), EscAction::LowerLayer);
    }
}

