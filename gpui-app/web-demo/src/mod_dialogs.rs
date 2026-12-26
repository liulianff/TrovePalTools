use super::*;
use gpui_kit::component::{
    input::{Textarea, TextareaState},
    ActiveTheme as _, IconName,
};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct Config {
    saved: Option<String>,
    backups: Vec<(u32, String)>,
    next_backup: u32,
}

impl Config {
    fn snapshot(&mut self, value: String) {
        self.next_backup += 1;
        self.backups.insert(0, (self.next_backup, value));
        self.backups.truncate(5);
    }
}

pub(super) struct Library {
    pub enabled: HashSet<&'static str>,
    installed: HashSet<&'static str>,
    configs: HashMap<&'static str, Config>,
    pub last_toggle: Option<(&'static str, bool)>,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            enabled: ["effects", "mount", "sound", "preset"]
                .into_iter()
                .collect(),
            installed: MODS.iter().map(|m| m.id).collect(),
            configs: HashMap::new(),
            last_toggle: None,
        }
    }
}

impl Library {
    pub fn contains(&self, id: &str) -> bool {
        self.installed.contains(id)
    }

    pub fn total(&self) -> usize {
        self.installed.len()
    }

    pub(super) fn install(&mut self, sample: &Sample) {
        // New mods start disabled, using the same toggle flow as local samples.
        self.installed.insert(sample.id);
    }

    fn cfg(&self, id: &'static str) -> String {
        self.configs
            .get(id)
            .and_then(|cfg| cfg.saved.clone())
            .unwrap_or_else(|| format!("[{id}]\nvisible=true\nscale=1.0"))
    }
}

pub(super) enum Dialog {
    Conflict(&'static str, &'static str),
    Delete(&'static str),
    Manager,
    Edit {
        id: &'static str,
        editor: Entity<TextareaState>,
        backups: bool,
        return_to_manager: bool,
        _change: Subscription,
    },
}

impl ModDemo {
    pub(super) fn library(&self) -> &Library {
        &self.libraries[Self::target_index(self.target)]
    }

    pub(super) fn library_mut(&mut self) -> &mut Library {
        let index = Self::target_index(self.target);
        &mut self.libraries[index]
    }

    pub(super) fn install_library(&self) -> &Library {
        &self.libraries[Self::target_index(self.work.install_target)]
    }

    pub(super) fn target_index(target: &str) -> usize {
        match target {
            "SteamPTS" => 1,
            "GlyphLive" => 2,
            _ => 0,
        }
    }

    pub(super) fn open_dialog(
        &mut self,
        dialog: Dialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialog = Some(dialog);
        window.focus(&self.demo_focus, cx);
        cx.notify();
    }

    pub(super) fn close_dialog(&mut self, cx: &mut Context<Self>) {
        self.dialog = if matches!(
            self.dialog,
            Some(Dialog::Edit {
                return_to_manager: true,
                ..
            })
        ) {
            Some(Dialog::Manager)
        } else {
            None
        };
        cx.notify();
    }

    pub(super) fn request_toggle(
        &mut self,
        id: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if enabled {
            if let Some(other) =
                Self::conflict_peer(id).filter(|other| self.library().enabled.contains(other))
            {
                self.dialog = Some(Dialog::Conflict(id, other));
                self.focus_dialog = true;
                cx.notify();
                return;
            }
        }
        self.apply_toggle(id, enabled, cx);
    }

    pub(super) fn conflict_peer(id: &str) -> Option<&'static str> {
        match id {
            "map" => Some("hud"),
            "hud" => Some("map"),
            _ => None,
        }
    }

    fn apply_toggle(&mut self, id: &'static str, enabled: bool, cx: &mut Context<Self>) {
        let lib = self.library_mut();
        if lib.contains(id) {
            lib.last_toggle = Some((id, lib.enabled.contains(id)));
            if enabled {
                lib.enabled.insert(id);
            } else {
                lib.enabled.remove(id);
            }
            cx.notify();
        }
    }

    fn delete_sample(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let lib = self.library_mut();
        lib.installed.remove(id);
        lib.enabled.remove(id);
        lib.configs.remove(id);
        if lib.last_toggle.is_some_and(|(key, _)| key == id) {
            lib.last_toggle = None;
        }
        if self.detail == Some(id) {
            self.detail = None;
        }
        self.close_dialog(cx);
    }

    pub(super) fn open_config(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.library().contains(id) {
            return;
        }
        let return_to_manager = matches!(self.dialog, Some(Dialog::Manager));
        let current = self.library().cfg(id);
        let editor = cx.new(|cx| TextareaState::new(window, cx).default_value(current));
        let change = cx.subscribe_in(&editor, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.open_dialog(
            Dialog::Edit {
                id,
                editor,
                backups: false,
                return_to_manager,
                _change: change,
            },
            window,
            cx,
        );
    }

    fn save_config(&mut self, id: &'static str, value: String, cx: &mut Context<Self>) {
        let lib = self.library_mut();
        let old = lib.cfg(id);
        if value != old {
            let cfg = lib.configs.entry(id).or_default();
            cfg.snapshot(old);
            cfg.saved = Some(value);
        }
        cx.notify();
    }

    fn backup_config(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let lib = self.library_mut();
        let saved = lib.cfg(id);
        lib.configs.entry(id).or_default().snapshot(saved);
        cx.notify();
    }

    fn restore_config(
        &mut self,
        id: &'static str,
        backup: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Dialog::Edit { editor, .. }) = &self.dialog else {
            return;
        };
        let editor = editor.clone();
        let old = self.library().cfg(id);
        if editor.read(cx).value().as_str() != old {
            return;
        }
        let value = self
            .library()
            .configs
            .get(id)
            .and_then(|cfg| cfg.backups.iter().find(|(n, _)| *n == backup))
            .map(|(_, value)| value.clone());
        if let Some(value) = value {
            self.save_config(id, value.clone(), cx);
            editor.update(cx, |field, cx| field.set_value(value, window, cx));
        }
    }

    pub(super) fn sample_label(&self, id: &'static str) -> &'static str {
        samples()
            .find(|sample| sample.id == id)
            .map(|m| self.word(m.title, m.name))
            .unwrap_or(id)
    }

    pub(super) fn dialog_summary(&self, cx: &Context<Self>) -> Option<String> {
        Some(match self.dialog.as_ref()? {
            Dialog::Conflict(id, peer) => format!(
                "{}: {id} / {peer}",
                self.word("冲突确认", "Conflict confirmation")
            ),
            Dialog::Delete(id) => format!("{}: {id}", self.word("删除确认", "Delete confirmation")),
            Dialog::Manager => self.word("配置管理", "Configuration manager").into(),
            Dialog::Edit { id, editor, .. } => {
                let dirty = editor.read(cx).value().as_str() != self.library().cfg(id);
                let count = self
                    .library()
                    .configs
                    .get(id)
                    .map_or(0, |cfg| cfg.backups.len());
                format!(
                    "{}: {id} · {} · {} {count}",
                    self.word("配置编辑", "Configuration editor"),
                    if dirty {
                        self.word("未保存", "Unsaved")
                    } else {
                        self.word("已保存", "Saved")
                    },
                    self.word("备份", "Backups")
                )
            }
        })
    }

    pub(super) fn render_dialog(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let close = |this: &mut Self, cx: &mut Context<Self>| this.close_dialog(cx);
        let heading = |icon, tone, title| {
            overlay::head(&theme, icon, tone).child(overlay::title(&theme, title))
        };
        let panel = |width| overlay::panel(&theme, width).max_w(relative(0.94));
        let cancel = self.word("取消", "Cancel");
        let (key, body) = match self.dialog.as_ref()? {
            Dialog::Conflict(id, peer) => {
                let id = *id;
                (
                    "demo-conflict",
                    panel(460.)
                        .child(heading(
                            IconName::TriangleAlert,
                            overlay::Tone::Danger,
                            self.word("启用会产生冲突", "Enabling causes a conflict"),
                        ))
                        .child(overlay::line(
                            &theme,
                            format!(
                                "{} · {}",
                                self.sample_label(id),
                                self.word(
                                    "与下列已启用的模组使用同一份示例资源。",
                                    "Overlaps with the enabled sample mod below."
                                )
                            ),
                        ))
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .rounded(px(5.))
                                .bg(p.input)
                                .child(self.sample_label(peer)),
                        )
                        .child(
                            overlay::footer()
                                .child(self.action(
                                    p,
                                    "conflict-cancel",
                                    cancel,
                                    false,
                                    |this, _, cx| this.close_dialog(cx),
                                    cx,
                                ))
                                .child(
                                    widgets::button("conflict-confirm")
                                        .primary()
                                        .label(self.word("仍然启用", "Enable anyway"))
                                        .render(p)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.apply_toggle(id, true, cx);
                                            this.close_dialog(cx);
                                        })),
                                ),
                        ),
                )
            }
            Dialog::Delete(id) => {
                let id = *id;
                (
                    "demo-delete",
                    panel(440.)
                        .child(heading(IconName::Ban, overlay::Tone::Danger, self.word("删除模组", "Delete mod")))
                        .child(overlay::line(&theme, self.sample_label(id)))
                        .child(overlay::line(&theme, self.word("只删除当前目标中的示例模组、配置和备份，不会修改本机文件。", "Removes this sample mod, config, and backups from the current demo target only.")))
                        .child(overlay::footer()
                            .child(self.action(p, "delete-cancel", cancel, false, |this, _, cx| this.close_dialog(cx), cx))
                            .child(widgets::button("delete-confirm").danger().label(self.word("删除", "Delete")).render(p)
                                .on_click(cx.listener(move |this, _, _, cx| this.delete_sample(id, cx))))),
                )
            }
            Dialog::Manager => {
                let rows = samples()
                    .filter(|m| self.library().contains(m.id))
                    .map(|m| {
                        let id = m.id;
                        h_flex()
                            .justify_between()
                            .items_center()
                            .p_2()
                            .border_b_1()
                            .border_color(p.line)
                            .child(self.sample_label(id))
                            .child(self.action(
                                p,
                                ElementId::from(SharedString::from(format!("cfg-select-{id}"))),
                                self.word("编辑", "Edit"),
                                false,
                                move |this, window, cx| this.open_config(id, window, cx),
                                cx,
                            ))
                    })
                    .collect::<Vec<_>>();
                ("demo-config-manager", panel(600.)
                    .child(heading(IconName::Settings, overlay::Tone::Accent, self.word("模组配置", "Mod settings")))
                    .child(overlay::line(&theme, self.word("选择一个示例模组。配置和备份仅存于本次演示。", "Choose a sample mod. Configs and backups are kept in this demo only.")))
                    .child(v_flex().id("demo-configs").max_h(px(310.)).overflow_y_scroll().children(rows))
                    .when(self.library().total() == 0, |el| el.child(overlay::line(&theme, self.word("没有可配置的示例模组。", "No sample mods to configure."))))
                    .child(overlay::footer().child(self.action(p, "cfg-manager-close", self.word("关闭", "Close"), false, |this, _, cx| this.close_dialog(cx), cx))))
            }
            Dialog::Edit {
                id,
                editor,
                backups,
                return_to_manager,
                ..
            } => {
                let id = *id;
                let dirty = editor.read(cx).value().as_str() != self.library().cfg(id);
                let save_editor = editor.clone();
                let backup_rows = self
                    .library()
                    .configs
                    .get(id)
                    .map(|cfg| {
                        cfg.backups
                            .iter()
                            .map(|(number, _)| {
                                let number = *number;
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .py_1()
                                    .px_2()
                                    .border_b_1()
                                    .border_color(p.line)
                                    .child(format!("{} #{number}", self.word("备份", "Backup")))
                                    .child(self.action(
                                        p,
                                        ElementId::from(SharedString::from(format!(
                                            "cfg-restore-{number}"
                                        ))),
                                        self.word("恢复", "Restore"),
                                        dirty,
                                        move |this, window, cx| {
                                            this.restore_config(id, number, window, cx)
                                        },
                                        cx,
                                    ))
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                ("demo-config-edit", panel(640.)
                    .child(heading(IconName::Settings, overlay::Tone::Accent, self.word("编辑模组配置", "Edit mod config")))
                    .child(overlay::line(&theme, format!("{} · {}", self.sample_label(id), self.target)))
                    .child(div().h(px(132.)).child(Textarea::new(editor).h_full()))
                    .child(overlay::line(&theme, if dirty {
                        self.word("有未保存的更改。关闭会放弃草稿；保存后可恢复备份。", "Unsaved changes. Closing discards the draft; save before restoring.")
                    } else {
                        self.word("保存时自动备份上一个版本；每份配置最多保留 5 条。", "Saving backs up the previous version. Up to five backups per config.")
                    }))
                    .when(*backups, |el| el.child(v_flex().gap_1()
                        .child(h_flex().justify_between().items_center().child(self.word("备份记录", "Backup history"))
                            .child(self.action(p, "cfg-backup-now", self.word("备份当前版本", "Back up saved config"), dirty,
                                move |this, _, cx| this.backup_config(id, cx), cx)))
                        .when(backup_rows.is_empty(), |el| el.child(overlay::line(&theme, self.word("暂无备份。", "No backups yet."))))
                        .child(v_flex().id("cfg-backup-list").max_h(px(116.)).overflow_y_scroll().children(backup_rows))))
                    .child(overlay::footer()
                        .child(self.action(p, "cfg-backups", if *backups { self.word("收起备份", "Hide backups") } else { self.word("查看备份", "Show backups") }, false,
                            |this, _, cx| {
                                if let Some(Dialog::Edit { backups, .. }) = &mut this.dialog { *backups = !*backups; cx.notify(); }
                            }, cx))
                        .child(div().flex_1())
                        .child(self.action(p, "cfg-close", if *return_to_manager { self.word("返回", "Back") } else { self.word("关闭", "Close") }, false,
                            |this, _, cx| this.close_dialog(cx), cx))
                        .child(widgets::button("cfg-save").primary().disabled(!dirty).label(self.word("保存", "Save")).render(p)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let value = save_editor.read(cx).value().to_string();
                                this.save_config(id, value, cx);
                            })))))
            }
        };
        Some(overlay::mount_closable(key, &theme, body, cx, close))
    }
}
