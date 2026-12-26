//! 模组配置面板：配置文件管理器 + 编辑/表单视图。
//!
//! 方法属于 `impl AppShell`，拆文件只为可读性；状态仍集中在 AppShell。

use super::*;

impl AppShell {
    /// 打开模组配置（自绘 overlay,对齐 web 配置编辑器）。
    /// cfg 是小文本文件,同步读即可;不存在的配置先建空文件再打开（web「新建配置」同款）。
    pub(crate) fn open_mod_config(&mut self, file_name: String, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.mods_effective_target();
        let mut info = match self.service.mod_config(&target, &file_name) {
            Ok(i) => i,
            Err(e) => {
                self.push_toast(e, crate::overlay::Tone::Danger, cx);
                cx.notify();
                return;
            }
        };
        if !info.exists {
            // web onEditConfig：未配置的模组先创建空配置再进编辑器
            if let Err(e) = self.service.create_mod_config(&target, &file_name) {
                self.push_toast(e, crate::overlay::Tone::Danger, cx);
                return;
            }
            self.push_toast(
                i18n::t("modcfg.created"),
                crate::overlay::Tone::Success,
                cx,
            );
            info = self.service.mod_config(&target, &file_name).unwrap_or(info);
        }
        let fields: Vec<crate::shell::CfgField> = parse_cfg(&info.content)
            .iter()
            .filter_map(|l| match l {
                CfgLine::Pair { key, value } => {
                    let v = key.clone();
                    // 值超长（>80 字符）用多行 Textarea 以便换行查看，短值仍单行（对齐 web）
                    let ent = if value.chars().count() > 80 {
                        let inner = cx.new(|cx| {
                            gpui_kit::component::input::TextareaState::new(window, cx)
                                .default_value(value.clone())
                        });
                        gpui_kit::component::input::AnyInputState::from(inner)
                    } else {
                        let inner = cx.new(|cx| {
                            gpui_kit::component::input::InputState::new(window, cx)
                                .default_value(value.clone())
                                .placeholder(v)
                        });
                        gpui_kit::component::input::AnyInputState::from(inner)
                    };
                    Some(crate::shell::CfgField {
                        key: key.clone(),
                        value: ent,
                        h: std::rc::Rc::new(std::cell::Cell::new(64.0)),
                    })
                }
                _ => None,
            })
            .collect();
        let formable = !fields.is_empty() && !info.truncated;
        // 文本视图:代码编辑器模式(行号)+ INI 高亮(皮肤定格取色)
        let theme = cx.theme().clone();
        let p_cfg = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let colors = crate::ini_highlighter::IniColors::from_palette(&p_cfg);
        let text = cx.new(|cx| {
            let mut st = gpui_kit::base::input::EditorState::new(window, cx)
                .default_value(info.content.clone())
                .line_number(true)
                .folding(true);
            st.set_highlighter_factory(
                std::rc::Rc::new(move |_| {
                    Some(Box::new(crate::ini_highlighter::IniHighlighter::new(
                        colors,
                    )))
                }),
                cx,
            );
            st.set_highlighter("ini", cx);
            st
        });
        // web:从管理器点「编辑配置」后管理器关闭,不叠两层弹窗
        self.cfg_mgr_open = false;
        self.cfg_edit = Some(crate::shell::CfgEdit {
            file: file_name.clone(),
            target,
            truncated: info.truncated,
            view_form: formable,
            text,
            fields,
            origin: info.content,
            backups_open: false,
        });
        self.load_backups(file_name, cx);
        cx.notify();
    }

    pub(super) fn save_cfg(&mut self, file: String, target: String, content: String, cx: &mut Context<Self>) {
        self.cfg_edit = None;
        self.spawn_action(cx, move |svc| {
            svc.save_mod_config(&target, &file, &content)?;
            Ok(t_or("mods.cfgSaved", "配置已保存"))
        });
    }

    /// 模组配置管理器（web cfgManagerOpen 弹窗）：列出含 SWF 的模组,
    /// 每行 文件名+作者·描述+已配置徽标+编辑按钮,底部打开配置目录。
    pub(crate) fn overlay_cfg_manager(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let rows: Vec<&trovepal_core::mods::Mod> =
            self.mods.iter().filter(|m| m.has_swf).collect();
        let configured = rows.iter().filter(|m| m.has_config).count();

        let mut panel = crate::overlay::panel(&theme, if prism { 600. } else { 660. })
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(self.overlay_head_icon(&p, "gear", crate::overlay::Tone::Accent))
                    .child(crate::overlay::title(&theme, i18n::t("modcfg.managerTitle")))
                    .child(div().flex_1())
                    .child(
                        widgets::icon_button(&p, "cfgm-close", "close", i18n::t("common.close"), false,
                            |this, _, cx| {
                                this.cfg_mgr_open = false;
                                cx.notify();
                            }, cx),
                    ),
            )
            .child(crate::overlay::line(&theme, i18n::t("modcfg.managerTip")))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child({
                        let (fg, border, bg) = p.tone_colors(crate::theme::Tone::Jade);
                        widgets::badge(
                            &p,
                            i18n::tf("modcfg.configuredCount", &[configured.to_string()]),
                            fg,
                            border,
                            bg,
                            false,
                            true,
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(i18n::tf("modcfg.managerCount", &[rows.len().to_string()])),
                    ),
            );

        let list: AnyElement = if rows.is_empty() {
            v_flex().items_center().py(px(18.)).child(
                div().text_size(px(12.5)).text_color(p.ink3).child(
                    i18n::t("modcfg.managerEmpty"),
                ),
            ).into_any_element()
        } else {
            div().child(
            v_flex()
                .max_h(px(320.))
                .overflow_y_scrollbar()
                // 右侧留出滚动条条带(配置管理器行不被压)
                .pr(px(14.))
                .gap(px(2.))
                .children(rows.iter().map(|m| {
                    let name = m.file_name.clone();
                    let has_cfg = m.has_config;
                    let author = if m.author.is_empty() {
                        i18n::t("modrow.unknownAuthor")
                    } else {
                        m.author.clone()
                    };
                    let desc = m.description.chars().take(60).collect::<String>();
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .min_h(px(36.))
                        .px(px(6.))
                        .rounded(px(if prism { 9. } else { 5. }))
                        .hover(move |s| s.bg(p.hover))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .font_family(widgets::MONO_FONT)
                                        .text_size(px(12.5))
                                        .font_weight(widgets::W600)
                                        .text_color(p.ink)
                                        .truncate()
                                        .child(name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.ink3)
                                        .truncate()
                                        .child(if desc.is_empty() {
                                            author.clone()
                                        } else {
                                            format!("{author} · {desc}")
                                        }),
                                ),
                        )
                        .child({
                            let (fg, border, bg) = if has_cfg {
                                p.tone_colors(crate::theme::Tone::Jade)
                            } else {
                                (p.ink3, p.line, p.panel2)
                            };
                            widgets::badge(
                                &p,
                                i18n::t(if has_cfg {
                                    "modcfg.configured"
                                } else {
                                    "modcfg.notConfigured"
                                }),
                                fg,
                                border,
                                bg,
                                false,
                                true,
                            )
                        })
                        .child(
                            widgets::button(format!("cfgm-edit-{name}"))
                                .small()
                                .label(i18n::t(if has_cfg {
                                    "modcfg.editConfig"
                                } else {
                                    "modcfg.newConfig"
                                }))
                                .render(&p)
                                .on_click(cx.listener({
                                    let n = name.clone();
                                    move |this, _, window, cx| this.open_mod_config(n.clone(), window, cx)
                                })),
                        )
                    }
                ))
            ).into_any_element()
        };
        panel = panel.child(list).child(
            crate::overlay::footer()
                .child(
                    widgets::button("cfgm-dir")
                        .icon("folder")
                        .label(i18n::t("modcfg.openCfgDir"))
                        .render(&p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.spawn_action(cx, move |svc| {
                                svc.open_mod_cfgs_dir()?;
                                Ok(String::new())
                            });
                        })),
                )
                .child(div().flex_1())
                .child(
                    widgets::button("cfgm-close2")
                        .label(i18n::t("common.close"))
                        .render(&p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cfg_mgr_open = false;
                            cx.notify();
                        })),
                ),
        );
        crate::overlay::mount_closable("cfg-mgr", &theme, panel, cx, |this, cx| {
            this.cfg_mgr_open = false;
            cx.notify();
        })
    }

    /// 模组配置编辑器（自绘 overlay）：表单/文本双视图 + 截断提示 + 外部打开/取消/保存。
    pub(crate) fn overlay_cfg_edit(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(edit) = self.cfg_edit.as_ref() else {
            return div().into_any_element();
        };
        let weak_self = cx.entity().downgrade();
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let width = if prism { 920. } else { 780. };

        // 表单视图：按节分组（首个 section 之前的字段归入 noSection 组）
        let mut form_body = v_flex().gap(px(12.));
        if edit.view_form {
            let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
            let mut idx = 0usize;
            for line in parse_cfg(&edit.origin) {
                match line {
                    CfgLine::Section(name) => {
                        groups.push((name, Vec::new()));
                    }
                    CfgLine::Pair { .. } => {
                        if groups.is_empty() {
                            groups.push((String::new(), Vec::new()));
                        }
                        groups.last_mut().unwrap().1.push(idx);
                        idx += 1;
                    }
                    CfgLine::Raw(_) => {}
                }
            }
            if groups.iter().all(|(_, f)| f.is_empty()) {
                form_body = form_body.child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("modcfg.noParsed")),
                );
            }
            for (section, field_idx) in groups.iter() {
                if field_idx.is_empty() {
                    continue;
                }
                let mut g = v_flex().gap(px(4.));
                if !section.is_empty() {
                    g = g.child(
                        div()
                            .text_size(px(11.))
                            .font_weight(widgets::W650)
                            .text_color(p.accent_text)
                            .child(format!("[{section}]")),
                    );
                }
                for &fi in field_idx {
                    let Some(field) = edit.fields.get(fi) else {
                        continue;
                    };
                    g = g.child(
                        h_flex()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                div()
                                    .w(px(210.))
                                    .flex_none()
                                    .font_family(widgets::MONO_FONT)
                                    .text_size(px(12.))
                                    .text_color(p.ink2)
                                    .truncate()
                                    .child(field.key.clone()),
                            )
                            .child(
                                div().flex_1().min_w_0().child(match field.value.as_input() {
                                    Some(ent) => widgets::input_shell(
                                        &p,
                                        widgets::input_focused(field.value.clone(), cx, window),
                                        gpui_kit::component::input::Input::new(ent)
                                            .focus_bordered(false),
                                    )
                                    .into_any_element(),
                                    None => {
                                        // 多行字段:高度可拖拽调高(把手在下方)
                                        let h_cell = field.h.clone();
                                        v_flex()
                                            .w_full()
                                            .child(widgets::input_shell(
                                                &p,
                                                widgets::input_focused(
                                                    field.value.clone(),
                                                    cx,
                                                    window,
                                                ),
                                                gpui_kit::component::input::Textarea::new(
                                                    field
                                                        .value
                                                        .as_textarea()
                                                        .expect("非单行即多行"),
                                                )
                                                .bordered(false)
                                                .h(px(field.h.get())),
                                            ))
                                            .child(
                                                div()
                                                    .id(row_id2("cfge-rs", &field.key, "h"))
                                                    .w_full()
                                                    .h(px(5.))
                                                    .rounded(px(2.5))
                                                    .mt(px(2.))
                                                    .bg(p.line.opacity(0.55))
                                                    .hover(|s| {
                                                        s.bg(p.accent.opacity(0.65))
                                                    })
                                                    .cursor(
                                                        gpui_kit::CursorStyle::ResizeUpDown,
                                                    )
                                                    .on_mouse_down(
                                                        gpui_kit::MouseButton::Left,
                                                        cx.listener(
                                                            move |this,
                                                                  ev: &gpui_kit::MouseDownEvent,
                                                                  _,
                                                                  cx| {
                                                                this.cfg_field_resize =
                                                                    Some(
                                                                        crate::shell::CfgFieldResize {
                                                                            h: h_cell.clone(),
                                                                            start_y: ev
                                                                                .position
                                                                                .y
                                                                                .as_f32(),
                                                                            start_h: h_cell
                                                                                .get(),
                                                                        },
                                                                    );
                                                                cx.notify();
                                                            },
                                                        ),
                                                    ),
                                            )
                                            .into_any_element()
                                    }
                                }),
                            ),
                    );
                }
                form_body = form_body.child(g);
            }
        }

        // 编辑器开着时每帧执行:直接比对 SharedString 与 &str,过去 to_string()
        // 把全文复制一份再做比较(clippy cmp_owned)
        let value = edit.text.read(cx).value();
        let unchanged = !edit.view_form && &*value == edit.origin;
        let body: gpui_kit::AnyElement = if edit.view_form {
            div()
                .max_h(px(430.))
                .overflow_y_scrollbar()
                // 滚动条贴容器右缘绘制;右侧留出条带,避免压住输入框右边缘
                // (与模组列表 SB_STRIP_W=14 同款约定)
                .pr(px(14.))
                .child(form_body)
                .into_any_element()
        } else {
            div()
                .h(px(430.))
                .child(
                    widgets::input_shell(
                        &p,
                        {
                            use gpui_kit::Focusable as _;
                            edit.text.read(cx).focus_handle(cx).is_focused(window)
                        },
                        gpui_kit::component::input::Editor::new(&edit.text)
                            .h_full()
                            .bordered(false),
                    )
                    .h_full(),
                )
                .into_any_element()
        };

        let file = edit.file.clone();
        let target = edit.target.clone();
        let panel = crate::overlay::panel(&theme, width)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(self.overlay_head_icon(&p, "gear", crate::overlay::Tone::Accent))
                    .child(
                        div()
                            .font_family(widgets::MONO_FONT)
                            .text_size(px(14.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .truncate()
                            .child(file.clone()),
                    )
                    .child(div().flex_1())
                    .child(
                        widgets::icon_button(&p, "cfge-close", "close", i18n::t("common.close"), false,
                            |this, _, cx| {
                                this.cfg_edit = None;
                                cx.notify();
                            }, cx),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(px(7.))
                    .child(
                        div().flex_1().child(widgets::segmented(
                            &p,
                            "cfge-view",
                            vec![
                                widgets::seg_opt("form", i18n::t("modcfg.viewForm")),
                                widgets::seg_opt("text", i18n::t("modcfg.viewText")),
                            ],
                            if edit.view_form { "form" } else { "text" },
                            true,
                            |this, id, window, cx| this.cfg_edit_switch_view(id == "form", window, cx),
                            cx,
                        )),
                    )
                    .when(edit.truncated, |el| {
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.bad_text)
                                .child(t_or("mods.cfgTruncated", "文件过大，只显示了前一部分")),
                        )
                    })
                    .child(
                        widgets::button("cfge-backups")
                            .small()
                            .kind(BtnKind::Quiet)
                            .label(i18n::t(if edit.backups_open {
                                "modcfg.collapseBackups"
                            } else {
                                "modcfg.backups"
                            }))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(e) = this.cfg_edit.as_mut() {
                                    e.backups_open = !e.backups_open;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(div().border_1().border_color(p.line).rounded(px(if prism { 12. } else { 6. })).p(px(10.)).child(body))
            // 警示条(对齐 web cfg-hint warn,表单/文本两视图都显示)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(if prism { 8. } else { 6. }))
                    .bg(p.warn.opacity(0.10))
                    .child(widgets::icon("warn", !prism, 13.).text_color(p.warn))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.5))
                            .text_color(p.warn)
                            .child(i18n::t("modcfg.editorHint")),
                    ),
            )
            .when(edit.backups_open, |panel| {
                panel.child(self.cfg_backups_section(&p, cx))
            })
            // 拖拽调高进行中:注册窗口级鼠标事件(canvas 在 paint 期挂下一帧监听)
            .when(self.cfg_field_resize.is_some(), |panel| {
                let weak = weak_self.clone();
                panel.child(
                    gpui_kit::canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            let weak_move = weak.clone();
                            window.on_mouse_event::<gpui_kit::MouseMoveEvent>(
                                move |ev, _phase, _window, cx| {
                                    let y = ev.position.y.as_f32();
                                    let _ = weak_move.update(cx, |this, cx| {
                                        if let Some(rs) = this.cfg_field_resize.as_ref() {
                                            rs.h.set(
                                                (rs.start_h + (y - rs.start_y)).clamp(40., 420.),
                                            );
                                        }
                                        cx.notify();
                                    });
                                },
                            );
                            let weak2 = weak.clone();
                            window.on_mouse_event::<gpui_kit::MouseUpEvent>(
                                move |_, _phase, _window, cx| {
                                    let _ = weak2.update(cx, |this, cx| {
                                        this.cfg_field_resize = None;
                                        cx.notify();
                                    });
                                },
                            );
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            })
            .child(
                crate::overlay::footer()
                    .child(
                        widgets::button("cfge-open")
                            .quiet()
                            .icon("external")
                            .label(i18n::t("modcfg.openExternal"))
                            .render(&p)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let f = file.clone();
                                let t = target.clone();
                                this.spawn_action(cx, move |svc| {
                                    svc.open_mod_config_file(&t, &f)?;
                                    Ok(String::new())
                                });
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        widgets::button("cfge-cancel")
                            .label(i18n::t("common.cancel"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cfg_edit = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        widgets::button("cfge-save")
                            .primary()
                            .disabled(unchanged)
                            .label(t_or("common.save", "保存"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let Some(edit) = this.cfg_edit.as_ref() else { return };
                                let content = if edit.view_form {
                                    Self::collect_form_content(edit, cx)
                                } else {
                                    edit.text.read(cx).value().to_string()
                                };
                                let file = edit.file.clone();
                                let target = edit.target.clone();
                                this.save_cfg(file, target, content, cx);
                            })),
                    ),
            );
        crate::overlay::mount_closable("cfg-edit", &theme, panel, cx, |this, cx| {
            this.cfg_edit = None;
            cx.notify();
        })
    }

    /// 表单/文本视图切换（双向同步,不丢编辑）：
    /// → 文本：把表单字段序列化回填 textarea；
    /// → 表单：以 textarea 当前内容为新基准重建字段（行结构变化也能带上）。
    pub(super) fn cfg_edit_switch_view(&mut self, to_form: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.cfg_edit.as_mut() else { return };
        if to_form {
            if edit.view_form {
                return;
            }
            let content = edit.text.read(cx).value().to_string();
            let fields = Self::build_cfg_fields(&content, window, cx);
            if fields.is_empty() && !content.trim().is_empty() {
                // 无可解析字段（截断/全注释）,留在文本视图
                return;
            }
            edit.origin = content;
            edit.fields = fields;
            edit.view_form = true;
        } else {
            if !edit.view_form {
                return;
            }
            let content = Self::collect_form_content(edit, cx);
            let entity = edit.text.clone();
            entity.update(cx, |t, cx| t.set_value(&content, window, cx));
            edit.view_form = false;
        }
        cx.notify();
    }

    pub(super) fn build_cfg_fields(
        content: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<crate::shell::CfgField> {
        parse_cfg(content)
            .iter()
            .filter_map(|l| match l {
                CfgLine::Pair { key, value } => {
                    let v = key.clone();
                    // 与 open_mod_config 同规则:值超长换多行
                    let ent = if value.chars().count() > 80 {
                        let inner = cx.new(|cx| {
                            gpui_kit::component::input::TextareaState::new(window, cx)
                                .default_value(value.clone())
                        });
                        gpui_kit::component::input::AnyInputState::from(inner)
                    } else {
                        let inner = cx.new(|cx| {
                            gpui_kit::component::input::InputState::new(window, cx)
                                .default_value(value.clone())
                                .placeholder(v)
                        });
                        gpui_kit::component::input::AnyInputState::from(inner)
                    };
                    Some(crate::shell::CfgField {
                        key: key.clone(),
                        value: ent,
                        h: std::rc::Rc::new(std::cell::Cell::new(64.0)),
                    })
                }
                _ => None,
            })
            .collect()
    }

    /// 表单视图序列化（值从各 Input entity 读出,行结构与原文保持一致）。
    pub(super) fn collect_form_content(edit: &crate::shell::CfgEdit, cx: &gpui_kit::App) -> String {
        let mut out = String::new();
        let mut it = edit.fields.iter();
        for line in parse_cfg(&edit.origin) {
            match line {
                CfgLine::Pair { key, .. } => {
                    let value = it
                        .next()
                        .map(|f| f.value.value(cx).to_string())
                        .unwrap_or_default();
                    out.push_str(&format!("{key}={value}\n"));
                }
                CfgLine::Section(name) => out.push_str(&format!("[{name}]\n")),
                CfgLine::Raw(s) => out.push_str(&format!("{s}\n")),
            }
        }
        out.trim_end_matches('\n').to_string()
    }
}

impl AppShell {
    /// 编辑器内的备份区（对齐 web cfg-backups）：立即备份 + 备份列表（恢复/删除）。
    fn cfg_backups_section(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let Some(edit) = self.cfg_edit.as_ref() else {
            return div();
        };
        let file = edit.file.clone();
        let loading = self.cfg_backups_for.as_deref() != Some(file.as_str());
        let mut sec = v_flex()
            .w_full()
            .gap(px(4.))
            .px(px(10.))
            .py(px(8.))
            .rounded(px(if p.is_prism() { 10. } else { 6. }))
            .border_1()
            .border_color(p.line)
            .bg(p.panel2)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink)
                            .child(i18n::t("modcfg.backups")),
                    )
                    .child(div().flex_1())
                    .child(
                        widgets::button("cfg-bk-now")
                            .small()
                            .kind(BtnKind::Quiet)
                            .label(i18n::t("modcfg.backupNow"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.backup_cfg_now(cx))),
                    ),
            );
        if loading {
            sec = sec.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child(i18n::t("modcfg.backupLoading")),
            );
        } else if self.cfg_backups.is_empty() {
            sec = sec.child(
                div()
                    .text_size(px(11.5))
                    .text_color(p.ink3)
                    .child(i18n::t("modcfg.backupEmpty")),
            );
        } else {
            sec = sec.children(self.cfg_backups.iter().map(|b| {
                let id = b.id.clone();
                let rid = id.clone();
                let did = id.clone();
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(2.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(format!(
                                "{}  ·  {} KB",
                                b.created_at,
                                (b.size as f64 / 1024.0).round() as i64
                            )),
                    )
                    .child(
                        widgets::button(SharedString::from(format!("cfg-restore-{rid}")))
                            .small()
                            .kind(BtnKind::Quiet)
                            .label(i18n::t("modcfg.restore"))
                            .render(p)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let rid = rid.clone();
                                this.restore_cfg_in_editor(rid, window, cx)
                            })),
                    )
                    .child(widgets::icon_button(
                        p,
                        SharedString::from(format!("cfg-delbk-{did}")),
                        "close",
                        i18n::t("modcfg.deleteBackup"),
                        false,
                        move |this, _w, cx| this.delete_cfg_backup_in_editor(did.clone(), cx),
                        cx,
                    ))
            }));
        }
        sec
    }
}
