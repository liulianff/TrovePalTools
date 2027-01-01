//! 模组与游戏数据加载、汉化更新器调度、导入与配置备份操作。

use super::chrome::thumb_range;
use super::*;

impl AppShell {
    pub(crate) fn active_target(&self) -> String {
        if !self.cfg.active_target.is_empty() {
            return self.cfg.active_target.clone();
        }
        self.targets.first().map(|t| t.id.clone()).unwrap_or_default()
    }


    // ---------- 数据装载 ----------

    pub(crate) fn reload_mods(&mut self, cx: &mut Context<Self>) {
        self.mods_reload_revision = self.mods_reload_revision.wrapping_add(1);
        let revision = self.mods_reload_revision;
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.mods.clear();
            self.thumbs.clear();
            self.row_text.clear();
            self.mods_rev = self.mods_rev.wrapping_add(1);
            return;
        }
        // 合并进行中的刷新请求，当前扫描返回后只补跑最新一次。
        if self.mods_loading {
            return;
        }
        let svc = Arc::clone(&self.service);
        let scan_target = target.clone();
        self.mods_loading = true;
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.list_mods(&scan_target) })
                .await;
            this.update(cx, |this, cx| {
                this.mods_loading = false;
                if revision != this.mods_reload_revision || target != this.mods_effective_target() {
                    if !this.mods_effective_target().is_empty() {
                        this.reload_mods(cx);
                    }
                    cx.notify();
                    return;
                }
                match res {
                    Ok(list) => {
                        this.mods = list;
                        this.mods_rev = this.mods_rev.wrapping_add(1);
                        this.mods_error = None;
                        this.thumbs.clear();
                        this.row_text.clear();
                        // 模组页在版:行内「有更新」提示随最新列表重算
                        this.refresh_mods_update(cx);
                        // 目录页在版:本地集合变了(删除/导入),安装态重算——
                        // mods_rev 已自增,签名必然不符,消灭「先算后增」的竞态窗口
                        if this.page == Page::Catalog {
                            this.refresh_catalog_installed(cx);
                        }
                        // 调试钩子：TROVEPAL_SCROLL=<逻辑像素> 直接把列表滚到该偏移。
                        // 合成输入（mouse_event / PostMessage）不会被 GPUI 接受，
                        // 滚动/点击类 UI 验证只能靠这个钩子驱动。
                        if let Ok(px_str) = std::env::var("TROVEPAL_SCROLL") {
                            if let Ok(off) = px_str.parse::<f32>() {
                                this.mods_scroll_override = Some(gpui_kit::px(off.max(0.)));
                            }
                        }
                        // 调试钩子：TROVEPAL_FILTER=all|on|off|update 设置筛选
                        if let Ok(v) = std::env::var("TROVEPAL_FILTER") {
                            match v.as_str() {
                                "on" => this.mods_status = 1,
                                "off" => this.mods_status = 2,
                                "update" => this.mods_update_only = true,
                                _ => this.mods_status = 0,
                            }
                        }
                    }
                    Err(e) => {
                        this.mods.clear();
                        this.thumbs.clear();
                        this.row_text.clear();
                        this.mods_rev = this.mods_rev.wrapping_add(1);
                        this.mods_error = Some(e);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn reload_game_facts(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let facts = cx
                .background_executor()
                .spawn(async move {
                    let langs = svc.languages().unwrap_or_default();
                    let fonts = svc.fonts().ok();
                    (langs, fonts)
                })
                .await;
            this.update(cx, |this, cx| {
                this.langs = facts.0;
                this.fonts = facts.1;
                this.register_glyph_families(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 把字体库里的 ttf 注册进文本系统，记下 file→family，供字形方块渲染
    /// （对齐 mygo 的 `fontGlyph`：已下载字体用其自身渲染首字）。
    ///
    /// 读盘+ttf 解析（CJK 字体数 MB~20MB）在后台做，`add_fonts` 必须 UI 线程。
    /// 全部字体并发读取解析后**一次回 UI 线程批量注册 + 单次 notify**——过去
    /// 每个字体各回一次 update + notify,15 个字体 = 15 次全树重绘。保持逐个
    /// `add_fonts`(而非整批一次):个别坏字体只影响自己,不拖垮整批。
    pub(crate) fn register_glyph_families(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.fonts.clone() else {
            return;
        };
        let pending: Vec<String> = snapshot
            .local
            .iter()
            .filter(|f| !f.file.is_empty() && !self.font_families.contains_key(&f.file))
            .map(|f| f.file.clone())
            .collect();
        if pending.is_empty() {
            return;
        }
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let tasks: Vec<_> = pending
                .into_iter()
                .map(|file| {
                    let svc = Arc::clone(&svc);
                    cx.background_executor().spawn(async move {
                        svc.font_bytes(&file).and_then(|bytes| {
                            let family =
                                trovepal_core::game_ttfname::family_name_from_bytes(&bytes);
                            if family.is_empty() {
                                Err("该字体没有可用的族名".to_string())
                            } else {
                                Ok((file, bytes, family))
                            }
                        })
                    })
                })
                .collect();
            let mut ok = Vec::new();
            for task in tasks {
                if let Ok(found) = task.await {
                    ok.push(found);
                }
            }
            this.update(cx, |this, cx| {
                let mut any = false;
                for (file, bytes, family) in ok {
                    if this.font_families.contains_key(&file) {
                        continue;
                    }
                    if cx
                        .text_system()
                        .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                        .is_ok()
                    {
                        this.font_families.insert(file, family);
                        any = true;
                    }
                }
                if any {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// 切换游戏显示语言（语言列行点击，已在游戏关闭门内）。
    pub(crate) fn switch_language(&mut self, name: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let name_for_msg = name.clone();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.set_language(&name) })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.push_toast(
                            i18n::tf("main.langSwitchOk", &[name_for_msg]),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                        this.reload_game_facts(cx);
                        let tip = format!(
                            "{} - {}",
                            trovepal_core::service::APP_NAME,
                            this.state.display_text()
                        );
                        trovepal_core::tray::set_tooltip(&tip);
                    }
                    Err(e) => this.push_toast(e, crate::overlay::Tone::Danger, cx),
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 安装目标分段控件的选择：落盘 + toast + 重检查（mygo selectActiveTarget）。
    pub(crate) fn select_active_target(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let busy = self.busy
            || matches!(self.state.phase.as_str(), "downloading" | "installing");
        if busy || id == self.active_target() {
            return;
        }
        let mut cfg = self.cfg.clone();
        cfg.active_target = id.to_string();
        let label = trovepal_core::gamedir::target_label_id(id);
        if let Err(e) = self.service.save_config(cfg) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
            return;
        }
        self.reload_config();
        self.state = self.service.state();
    self.push_toast(
        i18n::tf("main.targetSwitched", &[label]),
        crate::overlay::Tone::Info,
        cx,
    );
    // 过去在 UI 线程同步 check_now(网络请求),慢网/失败冻整窗
    self.check_now_bg(cx);
    self.reload_game_facts(cx);
    cx.notify();
}

    pub(crate) fn reload_config(&mut self) {
        self.cfg = self.service.config();
        self.targets = self.service.mod_targets();
    }

    // ---------- 操作 ----------

    pub(super) fn reclaim_idle_memory(&mut self) {
        trovepal_core::modcatalog::clear_parsed_catalog_cache();
        self.preview_cache.clear();
        self.catalog
            .trim_idle_caches(self.page == Page::Catalog, self.preview.is_some());
    }

    pub(crate) fn open_swf_coming_soon(&mut self, cx: &mut Context<Self>) {
        self.info_ask = Some(InfoAsk {
            title: i18n::t("swf.comingSoonTitle"),
            text: i18n::t("swf.comingSoonText"),
            ok: i18n::t("swf.comingSoonOk"),
        });
        cx.notify();
    }

    #[cfg(feature = "swf")]
    pub(crate) fn open_mod_swf(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if crate::shell::SWF_TOOL_LOCKED {
            self.open_swf_coming_soon(cx);
            return;
        }
        match self.service.mod_preview_path(&self.mods_effective_target(), name) {
            Ok(path) => {
                self.switch_page(Page::Swf, cx);
                let swf = self.ensure_swf(window, cx);
                swf.update(cx, |view, cx| view.open(path, window, cx));
            }
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
    }

    /// 获取当前设置的游戏根目录（优先 `service.game_dir()`，其次活跃目标目录）。
    pub(crate) fn configured_game_dir(&self) -> Option<std::path::PathBuf> {
        if let Ok(dir) = self.service.game_dir() {
            if !dir.trim().is_empty() {
                return Some(std::path::PathBuf::from(dir));
            }
        }
        let active = self.active_target();
        self.targets
            .iter()
            .find(|t| t.id == active)
            .or_else(|| self.targets.first())
            .map(|t| std::path::PathBuf::from(&t.dir))
    }

    /// 当前已登录账号用户名（供模组工具页自动填充空作者框）。
    pub(crate) fn logged_in_username(&self) -> Option<String> {
        self.feedback
            .session
            .as_ref()
            .map(|s| s.username.trim().to_string())
            .filter(|u| !u.is_empty())
    }

    /// 已登录时把账号用户名转发给已初始化的模组工具页。
    pub(crate) fn fill_mod_tools_author(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(mt) = self.mod_tools.clone() {
            let username = self.logged_in_username();
            mt.update(cx, |page, cx| {
                page.fill_mod_tools_author(username.as_deref(), window, cx)
            });
        }
    }

    /// 从模组管理一键跳转到「模组工具 → 模组解析 / 解包」并立即解析该 `.tmod`。
    pub(crate) fn open_mod_inspect(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.service.mod_preview_path(&self.mods_effective_target(), name) {
            Ok(path) => {
                let mt = self.ensure_mod_tools(window, cx);
                let game_dir = self.configured_game_dir();
                let username = self.logged_in_username();
                self.switch_page(Page::ModTools, cx);
                mt.update(cx, |page, cx| {
                    page.open_mod_inspect_path(
                        path,
                        game_dir.as_deref(),
                        username.as_deref(),
                        window,
                        cx,
                    )
                });
            }
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
    }

    pub(crate) fn switch_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::Swf && crate::shell::SWF_TOOL_LOCKED {
            self.open_swf_coming_soon(cx);
            return;
        }
        if self.page == page {
            return;
        }
        #[cfg(feature = "swf")]
        if self.page == Page::Swf {
            if let Some(view) = &self.swf {
                view.update(cx, |ws, cx| ws.leave(cx));
            }
        }
        if self.page == Page::Mods && page != Page::Mods {
            self.mods_leave();
        }
        if self.page == Page::Catalog && page != Page::Catalog {
            trovepal_core::modcatalog::clear_parsed_catalog_cache();
            self.catalog.trim_idle_caches(true, self.preview.is_some());
        }
        self.page = page;
        self.page_rev = self.page_rev.wrapping_add(1);
        self.mod_delete_ask = None;
        self.mod_conflict_ask = None;
        match page {
            Page::Mods => {
                // 进程快照(18ms)放后台：切页不再冻 UI，运行态晚一帧到位
                self.refresh_game_running_bg(cx);
                self.reload_mods(cx);
            }
            Page::Catalog => self.ensure_catalog_loaded(cx),
            Page::Launch => {
                self.refresh_launch_status_bg(cx);
                let _ = self.captcha_tick(cx);
                self.refresh_game_running_bg(cx);
            }
            Page::Settings => {
                // 注册表全量枚举(150ms)放后台 + 15s TTL：原来这一下会把界面冻住
                self.refresh_legacy_bg(cx, false);
                if self.settings_tab == SettingsTab::Data {
                    self.refresh_cache_usage_bg(cx);
                }
                self.autostart_blocked = self.service.autostart_blocked_by_system();
                self.ui_langs = trovepal_core::i18n::langs();
            }
            Page::Main => {}
            _ => {}
        }
        cx.notify();
    }

    /// 检查更新 / 下载更新共用一个忙标记，避免重复提交。
    /// 主页「下载更新 vX」：先过游戏运行确认门再安装（mygo downloadNow）。
    pub(crate) fn run_update_download(&mut self, cx: &mut Context<Self>) {
        let v = self.state.latest_version.clone();

        // 存在 Inno 旧汉化安装:先提示卸载(旧安装器的卸载流程会删语言文件,
        // 不先清理可能冲突;确认框给出「仍要更新」与「卸载旧版」两条路)。
        if !self.legacy.is_empty() && !self.legacy_busy {
            let first = self.legacy[0].id.clone();
            let v2 = v.clone();
            self.confirm = Some(ConfirmAsk {
                title: crate::pages::t_or("settings.legacyTitle", "检测到旧版安装"),
                text: i18n::tf(
                    "toast.updateLegacyWarn",
                    &[v2, self.legacy.len().to_string()],
                ),
                ok: crate::pages::t_or("settings.legacyUninstall", "卸载旧版"),
                danger: true,
                on_ok: Box::new(move |this, cx| {
                    let id = first.clone();
                    this.spawn_action(cx, move |svc| {
                        let res = svc.uninstall_legacy_iss(&id)?;
                        Ok(if res.fallback {
                            i18n::t("toast.legacyResidueCleared")
                        } else if res.version.trim().is_empty() {
                            i18n::t("toast.legacyUninstalled")
                        } else {
                            i18n::tf("toast.legacyUninstalledVersion", &[res.version])
                        })
                    });
                }),
            });
            cx.notify();
            return;
        }

        self.ask_game_for_update(
            v,
            Box::new(|this, cx| this.run_update(RunMode::Install, cx)),
            cx,
        );
    }

    /// 主页「重新检查汉化」。
    pub(crate) fn run_update_check(&mut self, cx: &mut Context<Self>) {
        self.run_update(RunMode::Check, cx);
    }

    pub(crate) fn run_update(&mut self, mode: RunMode, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { svc.run_once(mode) })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.state = this.service.state();
                this.pending_font = this.service.pending_font_choice();
                // 对齐 mygo handleOutcome：`detail` 是诊断串（"error: ..." /
                // "up-to-date: ..."），不能一律当成功提示弹绿。error 用红色，
                // uptodate/installed 用绿色，其余走本地化状态文本；没有状态
                // 文本才退回 detail。
                let kind = outcome.kind.as_str();
                let tone = match kind {
                    "error" => crate::overlay::Tone::Danger,
                    "uptodate" | "installed" => crate::overlay::Tone::Success,
                    _ => crate::overlay::Tone::Info,
                };
                let text = match kind {
                    "uptodate" => trovepal_core::i18n::tf(
                        "toast.checkUptodate",
                        std::slice::from_ref(&this.state.current_version),
                    ),
                    "busy" => outcome.detail.clone(),
                    _ => {
                        let localized = this.state.display_text();
                        if localized.is_empty() {
                            outcome.detail.clone()
                        } else {
                            localized
                        }
                    }
                };
                if !text.is_empty() {
                    this.push_toast(text, tone, cx);
                }
                this.reload_game_facts(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 拖入的 .tmod / .cfg / 压缩包 → 模组导入；.ttf/.otf/.ttc → 字体导入。
    pub(crate) fn import_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        // 拖入/导入进「当前查看目标」,与模组页页签一致
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.push_toast(i18n::t("mods.noTarget1"), crate::overlay::Tone::Warn, cx);
            cx.notify();
            return;
        }
        let svc = Arc::clone(&self.service);
        let total = paths.len();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut ok = 0usize;
                    let mut fonts = 0usize;
                    let mut last_err = String::new();
                    for p in &paths {
                        let lower = p.to_lowercase();
                        let is_font = lower.ends_with(".ttf")
                            || lower.ends_with(".otf")
                            || lower.ends_with(".ttc");
                        let res = if is_font {
                            svc.import_font_path(p).map(|_| fonts += 1)
                        } else {
                            svc.import_tmod_path(&target, p).map(|_| ok += 1)
                        };
                        if let Err(e) = res {
                            last_err = e;
                        }
                    }
                    (ok, fonts, last_err)
                })
                .await;
            this.update(cx, |this, cx| {
                let (ok, fonts, err) = res;
                let done = ok + fonts;
                let msg = if done == total {
                    if fonts == total {
                        i18n::tf("main.importFontOk", &[fonts.to_string()])
                    } else {
                        i18n::tf("main.importOk", &[ok.to_string()])
                    }
                } else if done == 0 {
                    format!("{}: {err}", i18n::t("main.importCancel"))
                } else {
                    i18n::tf("main.importOk", &[done.to_string()])
                };
                let tone = if done == total {
                    crate::overlay::Tone::Success
                } else {
                    crate::overlay::Tone::Warn
                };
                this.push_toast(msg, tone, cx);
                this.reload_mods(cx);
                this.refresh_game_running_bg(cx);
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 模组页「导入」按钮：系统文件对话框（模态阻塞，必须放后台任务）。
    pub(crate) fn import_via_dialog(&mut self, cx: &mut Context<Self>) {
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.push_toast(i18n::t("mods.noTarget1"), crate::overlay::Tone::Warn, cx);
            cx.notify();
            return;
        }
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.import_tmod_dialog(&target) })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(Some(r)) => {
                        let done = r.imported.len() + r.cfg_imported.len();
                        if done > 0 {
                            this.push_toast(
                                i18n::tf("toast.importOkN", &[done.to_string()]),
                                crate::overlay::Tone::Success,
                                cx,
                            );
                            if !r.cfg_backed_up.is_empty() {
                                this.push_toast(
                                    i18n::tf(
                                        "toast.importCfgBackedUp",
                                        &[r.cfg_backed_up.len().to_string()],
                                    ),
                                    crate::overlay::Tone::Info,
                                    cx,
                                );
                            }
                            this.push_toast(
                                i18n::t("toast.modsRestartHint"),
                                crate::overlay::Tone::Info,
                                cx,
                            );
                        } else {
                            let msg = r.errors.first().cloned().unwrap_or_default();
                            this.note =
                                Some(format!("{}: {msg}", i18n::t("main.importCancel")).into());
                        }
                        this.reload_mods(cx);
                    }
                    Ok(None) => {} // 用户取消：不打扰
                    Err(e) => {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }
                this.refresh_game_running_bg(cx);
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 字体列「导入」按钮：系统文件对话框（模态阻塞，必须放后台任务）。
    pub(crate) fn import_font_via_dialog(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.import_font_dialog() })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(Some(_)) => {
                        // 对齐 mygo importFont：成功用通用「导入成功」，取消按错误提示
                        this.push_toast(
                            i18n::t("main.importOk"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Ok(None) => {
                        this.push_toast(
                            i18n::t("main.importCancel"),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                    }
                    Err(e) => {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 展开某行时读它的配置备份列表。
    pub(crate) fn load_backups(&mut self, file: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        self.cfg_backups_for = Some(file.clone());
        let task = cx.spawn(async move |this, cx| {
            let f = file.clone();
            let list = cx
                .background_executor()
                .spawn(async move { svc.list_mod_cfg_backups(&target, &f).unwrap_or_default() })
                .await;
            this.update(cx, |this, cx| {
                if this.cfg_backups_for.as_deref() == Some(file.as_str()) {
                    this.cfg_backups = list;
                    cx.notify();
                }
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 编辑器内「立即备份」：cfg 是小文件，同步拷贝即可（与 open_mod_config 同哲学）。
    pub(crate) fn backup_cfg_now(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.cfg_edit.as_ref() else { return };
        let file = edit.file.clone();
        let target = edit.target.clone();
        match self.service.backup_mod_config(&target, &file) {
            Ok(_) => {
                self.push_toast(
                    i18n::t("modcfg.backupDone"),
                    crate::overlay::Tone::Success,
                    cx,
                );
                self.load_backups(file, cx);
            }
            Err(e) => self.push_toast(
                i18n::tf("modcfg.backupFailed", &[e]),
                crate::overlay::Tone::Danger,
                cx,
            ),
        }
    }

    /// 编辑器内「恢复」：还原后重开编辑器载入新内容，并保持备份区展开。
    pub(crate) fn restore_cfg_in_editor(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.cfg_edit.as_ref() else { return };
        let file = edit.file.clone();
        let target = edit.target.clone();
        if let Err(e) = self.service.restore_mod_cfg_backup(&target, &file, &id) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
            return;
        }
        self.push_toast(
            i18n::t("modcfg.restored"),
            crate::overlay::Tone::Success,
            cx,
        );
        let keep_backups_open = self.cfg_edit.as_ref().map(|e| e.backups_open).unwrap_or(true);
        self.open_mod_config(file.clone(), window, cx);
        if let Some(e) = self.cfg_edit.as_mut() {
            e.backups_open = keep_backups_open;
        }
        self.load_backups(file, cx);
    }

    /// 编辑器内「删除备份」。
    pub(crate) fn delete_cfg_backup_in_editor(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(edit) = self.cfg_edit.as_ref() else { return };
        let file = edit.file.clone();
        let target = edit.target.clone();
        if let Err(e) = self.service.delete_mod_cfg_backup(&target, &file, &id) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
            return;
        }
        self.push_toast(
            i18n::t("modcfg.backupDeleted"),
            crate::overlay::Tone::Success,
            cx,
        );
        self.load_backups(file, cx);
    }

    pub(crate) fn delete_empty_language(&mut self, name: String, cx: &mut Context<Self>) {
        self.spawn_action(cx, move |svc| {
            svc.delete_empty_language(&name)?;
            Ok(i18n::tf("main.langDeleteOk", std::slice::from_ref(&name)))
        });
    }

    /// 更新等待弹窗的「取消」：通知更新器放弃本次安装（对齐 CancelGameWait）。
    pub(crate) fn game_wait_cancel(&mut self, cx: &mut Context<Self>) {
        self.update_wait = None;
        self.service.cancel_update();
        self.state = self.service.state();
        self.push_toast(i18n::t("common.cancel"), crate::overlay::Tone::Info, cx);
        cx.notify();
    }

    /// 更新等待弹窗的「关闭 Trove 并继续」：杀游戏后放行更新器闸门。
    pub(crate) fn game_wait_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = self.update_wait.as_mut() {
            w.closing = true;
        }
        cx.notify();
        if !self.service.close_game() {
            self.update_wait = None;
            self.push_toast(
                i18n::t("toast.closeGameFail"),
                crate::overlay::Tone::Danger,
                cx,
            );
            return;
        }
        self.game_running = false;
        self.update_wait = None;
        self.service.confirm_game_closed();
        cx.notify();
    }

    /// 切皮肤（已收敛为单一 Monolith 语言，保留接口兼容）。
    #[allow(dead_code)]
    pub(crate) fn cycle_active_target(&mut self, cx: &mut Context<Self>) {
        if self.targets.len() < 2 {
            return;
        }
        let cur = self
            .targets
            .iter()
            .position(|t| t.id == self.cfg.active_target)
            .unwrap_or(0);
        let next_id: &'static str = match self.targets[(cur + 1) % self.targets.len()].id.as_str() {
            "SteamLive" => "SteamLive",
            "SteamPTS" => "SteamPTS",
            "GlyphLive" => "GlyphLive",
            "GlyphPTS" => "GlyphPTS",
            "CustomLive" => "CustomLive",
            "CustomPTS" => "CustomPTS",
            _ => return,
        };
        self.select_active_target(next_id, cx);
    }

    /// 旧版横幅的「卸载旧版」：危险确认后卸载并刷新（mygo askUninstallLegacy）。
    /// 卸载器丢失的条目改走「清除记录」语义（非危险、不跑卸载器、languages 保留）。
    pub(crate) fn ask_uninstall_legacy(&mut self, id: String, cx: &mut Context<Self>) {
        let found = self.legacy.iter().find(|i| i.id == id);
        let (title, text, ok, danger) = if found.map(|i| i.uninstaller_missing) == Some(true) {
            let name = found.map(|i| i.display_name.clone()).unwrap_or_default();
            (
                crate::pages::t_or("settings.legacyCleanupTitle", "清除旧版安装记录"),
                i18n::tf("settings.legacyCleanupConfirm", &[name]),
                i18n::t("settings.legacyCleanup"),
                false,
            )
        } else {
            (
                i18n::t("settings.legacyTitle"),
                i18n::t("settings.legacyHint"),
                i18n::t("settings.legacyUninstall"),
                true,
            )
        };
        self.ask_confirm(
            title,
            text,
            ok,
            danger,
            Box::new(move |this, cx| {
                this.legacy_busy = true;
                cx.notify();
                let svc = Arc::clone(&this.service);
                let task = cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { svc.uninstall_legacy_iss(&id) })
                        .await;
                    this.update(cx, |this, cx| {
                        this.legacy_busy = false;
                        match res {
                            Ok(r) => {
                                let msg = if r.fallback {
                                    i18n::t("toast.legacyResidueCleared")
                                } else if r.version_recorded {
                                    i18n::t("toast.legacyUninstalledVersion")
                                } else if !r.version.is_empty() {
                                    i18n::t("toast.legacyUninstalledNoVersion")
                                } else {
                                    i18n::t("toast.legacyUninstalled")
                                };
                                this.push_toast(msg, crate::overlay::Tone::Success, cx);
                                this.refresh_legacy_bg(cx, true);
                            }
                            Err(e) => this.push_toast(e, crate::overlay::Tone::Danger, cx),
                        }
                        cx.notify();
                    })
                    .ok();
                });
                this.push_task(task);
            }),
            cx,
        );
    }

    /// 主题切换
    pub(crate) fn mods_effective_target(&self) -> String {
        self.mods_view_target
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| self.active_target())
    }

    /// 模组列表「视图签名」：影响列表内容的全部输入都在这里。
    /// 只在渲染期比较（几个小对象 hash，成本可忽略），所以不需要在每个 setter 里手动挂钩。
    fn mods_view_signature(&self, cx: &Context<Self>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.mods_status.hash(&mut h);
        self.mods_tag.hash(&mut h);
        self.mods_author.hash(&mut h);
        self.mods_conflict_only.hash(&mut h);
        self.mods_update_only.hash(&mut h);
        self.mods_sort_name.hash(&mut h);
        self.mods_sort_desc.hash(&mut h);
        self.mods_view_target.hash(&mut h);
        self.mods_effective_target().hash(&mut h);
        self.search.read(cx).value().hash(&mut h);
        h.finish()
    }

    /// 列表内容一变就把滚动位置拉回顶部。
    ///
    /// 之前的问题：从 100 条筛到 5 条时滚动偏移还停在原处，viewport 里会是一片空白，
    /// 看起来像「筛选后什么都没有」。用签名对比的好处是**只认内容变化**——
    /// 用户自己滚动不会改签名，所以不会被强行拉回去。
    pub(crate) fn maybe_reset_mods_scroll(&mut self, cx: &Context<Self>) {
        if self.page != Page::Mods {
            return;
        }
        let sig = self.mods_view_signature(cx);
        if sig != self.mods_view_sig {
            self.mods_view_sig = sig;
            self.mods_scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)));
        }
    }

    fn compute_mods_item_sizes(&self, list: &[usize]) -> Vec<gpui_kit::gpui::Size<gpui_kit::Pixels>> {
        let base_h = crate::pages::mods::MOD_ROW_H_BASE;
        let open = self.mods_conflicts_open.as_deref();
        list.iter()
            .map(|&ix| {
                let h = if let Some(m) = self.mods.get(ix) {
                    if open == Some(m.file_name.as_str()) && !m.conflicts.is_empty() {
                        let rows = m.conflicts.len().div_ceil(3);
                        base_h + 20. + (rows as f32) * 28.
                    } else {
                        base_h
                    }
                } else {
                    base_h
                };
                gpui_kit::gpui::Size::new(gpui_kit::px(0.), gpui_kit::px(h))
            })
            .collect()
    }

    /// 按需重算「过滤 + 排序」后的列表。
    ///
    /// 之前 `mods_panel` 每帧调用 `mod_list()`：每帧 clone 100 个 Mod（含 String /
    /// Vec<String> 字段）+ 一次排序 ≈130µs，纯浪费——只有筛选条件或数据本身变了
    /// 才需要重算。这里用 `mods_view_sig + mods_rev` 做守卫。
    ///
    /// 注意必须在 `mods_panel` 之前调用（`render` 里紧挨着归顶逻辑）。
    pub(crate) fn refresh_mods_list(&mut self, cx: &Context<Self>) {
        if self.page != Page::Mods {
            return;
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.mods_view_sig.hash(&mut h);
        self.mods_rev.hash(&mut h);
        // 只有启用/禁用筛选依赖开关状态。普通视图沿用滚动锚点。
        if self.mods_status != 0 {
            self.mods_toggle_revision.hash(&mut h);
        }
        // 「有更新」集合异步到达/变化时,筛选结果要跟着重算(不计入滚动归顶签名)
        self.mods_update_rev.hash(&mut h);
        self.mods_update_only.hash(&mut h);
        let sig = h.finish();
        if sig != self.mods_list_sig {
            self.mods_list_sig = sig;
            let list = self.mod_list_indices(cx);
            let sizes = self.compute_mods_item_sizes(&list);
            self.mods_list_cache = std::rc::Rc::new(list);
            self.mods_item_sizes = std::rc::Rc::new(sizes);
            self.mods_conflicts_sizes_for = self.mods_conflicts_open.clone();
        } else if self.mods_conflicts_sizes_for != self.mods_conflicts_open {
            let sizes = self.compute_mods_item_sizes(&self.mods_list_cache);
            self.mods_item_sizes = std::rc::Rc::new(sizes);
            self.mods_conflicts_sizes_for = self.mods_conflicts_open.clone();
        }
        if let Some(offset) = self.mods_scroll_override.take() {
            self.mods_scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), -offset));
        }
    }

    /// 模组页行内「有更新」提示计算。
    ///
    /// 与目录页安装态同一套哈希机制,但键换成**本地模组名**:①后台扫当前查看
    /// 目标的本地内容哈希;②服务端反查(进程级缓存,与目录页共用);③哈希被
    /// 反查到且 ≠ 该 mod 最新文件哈希 → 记入「有更新」集合。
    /// **哈希反查不到的自装模组完全不接入 Trovesaurus 更新**(需求语义)。
    /// 目录数据用完整目录的 6h 磁盘缓存;反查失败不落签名,下次触发重试。
    pub(crate) fn refresh_mods_update(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Mods || self.mods_update_busy {
            return;
        }
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.mods_update = None;
            return;
        }
        let cur_sig = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            target.hash(&mut h);
            self.mods_rev.hash(&mut h);
            self.catalog.data_rev.hash(&mut h);
            h.finish()
        };
        if self.mods_update_sig == cur_sig && self.mods_update.is_some() {
            return;
        }
        self.mods_update_busy = true;
        let revision = (self.mods_rev, self.catalog.data_rev);
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let scan_target = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let local = svc.mod_content_hashes(&scan_target).ok()?;
                    if local.is_empty() {
                        return Some(HashMap::new());
                    }
                    let hashes: Vec<_> = local.values().cloned().collect();
                    let resolved = modcatalog::resolve_hashes_cached(&hashes)?;
                    if resolved.is_empty() {
                        return Some(HashMap::new());
                    }
                    let catalog = modcatalog::load_update_catalog_shared().ok()?;
                    let states = modcatalog::install_states_with_hot(
                        &catalog.all,
                        &local,
                        Some(&resolved),
                        Some(&catalog.hot_file_ids),
                    );
                    let mut stems = HashMap::new();
                    for (id, state) in states {
                        if state.needs_update {
                            if let Some(stem) = state.local_stem {
                                stems.insert(stem, id);
                            }
                        }
                    }
                    Some(stems)
                })
                .await;
            this.update(cx, |this, cx| {
                this.mods_update_busy = false;
                if target != this.mods_effective_target()
                    || revision != (this.mods_rev, this.catalog.data_rev)
                {
                    // 旧请求不能覆盖切换目标或重新扫描后的结果。
                    this.refresh_mods_update(cx);
                    return;
                }
                if result.is_some() {
                    this.mods_update_sig = cur_sig;
                }
                this.mods_update = Some(result.unwrap_or_default());
                this.mods_update_rev = this.mods_update_rev.wrapping_add(1);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 离开模组页：恢复活跃目标的启禁档案（对齐 mygo modsLeave → ApplyModProfile）。
    pub(crate) fn mods_leave(&mut self) {
        self.mods_view_target = None;
        self.mods_conflicts_open = None;
        let active = self.active_target();
        if !active.is_empty() {
            // 恢复活跃目标的启禁档案到 Trove.cfg(档案在配置里,直接写回)
            let _ = self.service.resync_mod_profile(&active);
        }
    }

    /// 设置搜索词(冲突明细点名字用;需要 window 才能写 InputState)。
    pub(crate) fn set_mods_search(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.search.clone();
        state.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    /// 模组页「有更新」徽章点击:跳到目录页并预填该模组名搜索,
    /// 让用户直接看到带「更新」按钮的那一行。
    pub(crate) fn jump_to_catalog_update(
        &mut self,
        stem: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 优先用目录里的正式名称(搜索匹配目录项的 name/author/description);
        // 目录数据还没装载时退回本地文件名兜底
        let mod_id = self.mods_update.as_ref().and_then(|m| m.get(&stem));
        let query = mod_id
            .and_then(|id| {
                self.catalog
                    .all
                    .as_ref()
                    .and_then(|all| all.iter().find(|m| &m.id == id))
                    .map(|m| m.name.clone())
            })
            .unwrap_or_else(|| stem.clone());
        self.catalog.filter_type.clear();
        self.catalog.author_filter.clear();
        self.catalog.list_sig = u64::MAX;
        self.switch_page(Page::Catalog, cx);
        let search = self.catalog.search.clone();
        search.update(cx, |s, cx| s.set_value(query, window, cx));
        cx.notify();
    }

    /// 清空全部筛选（搜索/状态/分类/作者/冲突）。
    pub(crate) fn clear_mod_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mods_status = 0;
        self.mods_tag.clear();
        self.mods_author.clear();
        self.mods_conflict_only = false;
        self.mods_update_only = false;
        // 搜索词也在筛选判定里（mods_filters_active 含 search）：只搜过关键词时
        // 不清它，「清除筛选」看起来就是毫无反应
        self.search.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        cx.notify();
    }

    pub(crate) fn mods_filters_active(&self, cx: &Context<Self>) -> bool {
        !self.search.read(cx).value().is_empty()
            || !self.mods_tag.is_empty()
            || !self.mods_author.is_empty()
            || self.mods_status != 0
            || self.mods_conflict_only
            || self.mods_update_only
    }

    /// 排序：同键再点翻转方向，换键重置为升序。
    pub(crate) fn select_mod_sort(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let is_name = key == "name";
        if self.mods_sort_name == is_name {
            self.mods_sort_desc = !self.mods_sort_desc;
        } else {
            self.mods_sort_name = is_name;
            self.mods_sort_desc = false;
        }
        cx.notify();
    }

    /// 删除确认浮层的「删除」。
    pub(crate) fn confirm_delete_mod(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.mod_delete_ask.take() else { return };
        self.delete_mod(file, cx);
    }

    /// 冲突确认浮层的「仍然启用」：跳过检查直接启用。
    pub(crate) fn confirm_conflict_enable(&mut self, cx: &mut Context<Self>) {
        let Some((file, _)) = self.mod_conflict_ask.take() else { return };
        self.apply_toggle_mod(file, true, cx);
    }

    /// 启禁入口：启用且列表里有与它冲突的已启用模组时，先弹冲突确认（mygo toggleMod）。
    pub(crate) fn toggle_mod(&mut self, file_name: String, enable: bool, cx: &mut Context<Self>) {
        if enable {
            let conflicts: Vec<String> = self
                .mods
                .iter()
                .find(|m| m.file_name == file_name)
                .map(|m| m.conflicts.clone())
                .unwrap_or_default();
            let blocking: Vec<String> = conflicts
                .into_iter()
                .filter(|c| {
                    self.mods
                        .iter()
                        .any(|m| &m.file_name == c && m.enabled)
                })
                .collect();
            if !blocking.is_empty() {
                self.mod_conflict_ask = Some((file_name, blocking));
                cx.notify();
                return;
            }
        }
        self.apply_toggle_mod(file_name, enable, cx);
    }

    /// 文件监听也会看到本应用刚写入的 Trove.cfg。仅外部状态确实变化时刷新列表。
    pub(super) fn refresh_enabled(&mut self, target: String, cx: &mut Context<Self>) {
        let revision = self.mods_toggle_revision;
        let scan = self.mods_reload_revision;
        self.push_task(cx.spawn(async move |this, cx| {
            // 给外部编辑器保存文件的时间，与目录变化的防抖间隔保持一致。
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let disabled = cx
                .background_executor()
                .spawn(async { game::disabled_mods() })
                .await;
            this.update(cx, |this, cx| {
                if scan != this.mods_reload_revision
                    || revision != this.mods_toggle_revision
                    || !target.eq_ignore_ascii_case(&this.mods_effective_target())
                {
                    return;
                }
                if this.mods_loading {
                    // 已在进行的扫描可能在配置写入之前读取了旧值。
                    this.reload_mods(cx);
                } else if sync_enabled(&mut this.mods, &disabled) {
                    this.mods_toggle_revision = this.mods_toggle_revision.wrapping_add(1);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// 实际执行启禁（单文件在途锁，防连点）。
    pub(crate) fn apply_toggle_mod(
        &mut self,
        file_name: String,
        enable: bool,
        cx: &mut Context<Self>,
    ) {
        if self.mod_toggle_busy.contains(&file_name) {
            return;
        }
        self.mod_toggle_busy.insert(file_name.clone());
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let fname = file_name.clone();
        let known = toggle_metadata(&self.mods, &file_name, enable);
        let revision = self.mods_toggle_revision;
        let scan = self.mods_reload_revision;
        self.push_task(cx.spawn(async move |this, cx| {
            let (target, res) = cx
                .background_executor()
                .spawn(async move {
                    let res = svc
                        .toggle_mod(&target, &fname, enable, &known)
                        .map(|()| game::disabled_mods());
                    (target, res)
                })
                .await;
            this.update(cx, |this, cx| {
                this.mod_toggle_busy.remove(&file_name);
                let overlapped = revision != this.mods_toggle_revision;
                this.mods_toggle_revision = this.mods_toggle_revision.wrapping_add(1);
                match &res {
                    Ok(_) => {
                        let key = if enable {
                            "toast.modEnabled"
                        } else {
                            "toast.modDisabled"
                        };
                        this.push_toast(
                            i18n::tf(key, &[file_name]),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(e.clone(), crate::overlay::Tone::Danger, cx),
                }
                // 并行写入的回调顺序不保证与落盘顺序一致。最后一个回调统一校准，
                // 包括某次写入成功、另一次失败的情况。目录变化仍由文件监听触发扫描。
                if !this.mod_toggle_busy.is_empty() {
                    return;
                }
                if overlapped
                    || this.mods_loading
                    || scan != this.mods_reload_revision
                    || target != this.mods_effective_target()
                {
                    this.reload_mods(cx);
                } else if let Ok(disabled) = res {
                    sync_enabled(&mut this.mods, &disabled);
                }
            })
            .ok();
        }));
    }

    pub(crate) fn delete_mod(&mut self, file_name: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let fname = file_name.clone();
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.delete_mod(&target, &fname) })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.push_toast(
                            i18n::tf("toast.modDeleted", &[file_name]),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                        this.reload_mods(cx);
                    }
                    Err(e) => {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub(crate) fn open_path(&mut self, path: String, cx: &mut Context<Self>) {
        if let Err(e) = self.service.open_path(&path) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
        }
    }

    /// 通用后台操作：跑一个阻塞动作，回来后统一刷新列表与提示。
    pub(crate) fn spawn_action<F>(&mut self, cx: &mut Context<Self>, work: F)
    where
        F: FnOnce(Arc<Service>) -> Result<String, String> + Send + 'static,
    {
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { work(svc) }).await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(msg) => {
                        if !msg.is_empty() {
                            // web:动作反馈一律右下角 toast(顶部 notice 只放常驻公告)
                            this.push_toast(msg, crate::overlay::Tone::Success, cx);
                        }
                        this.reload_mods(cx);
                        this.reload_game_facts(cx);
                        this.refresh_legacy_bg(cx, true);
                    }
                    Err(e) => this.push_toast(e, crate::overlay::Tone::Danger, cx),
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 当前窗口优先，前后各预取少量行。每批完成时重读滚动位置，丢弃旧目录的结果。
    pub(super) fn load_thumbs(&mut self, cx: &mut Context<Self>) {
        if !self.window_visible || self.page != Page::Mods || self.thumb_loading || self.mods_loading {
            return;
        }
        let scroll_top = (-f32::from(self.mods_scroll.offset().y)).max(0.);
        let top = (scroll_top / crate::pages::mods::MOD_ROW_H_BASE).floor() as usize;
        let height = f32::from(self.mods_scroll.bounds().size.height);
        let range = thumb_range(top, height, self.mods_list_cache.len());
        let visible = &self.mods_list_cache[range.clone()];
        if self.thumbs.len() > 96 {
            self.thumbs.retain(|ix, _| visible.contains(ix));
        }
        if self.row_text.len() > 128 {
            self.row_text.retain(|ix, _| visible.contains(ix));
        }
        let split = top.saturating_sub(range.start).min(visible.len());
        let names: Vec<_> = visible[split..]
            .iter()
            .chain(visible[..split].iter().rev())
            .copied()
            .filter(|ix| {
                !self.mods[*ix].preview_path.trim().is_empty() && !self.thumbs.contains_key(ix)
            })
            .take(8)
            .map(|ix| (ix, self.mods[ix].file_name.clone()))
            .collect();
        if names.is_empty() {
            return;
        }
        let target = self.mods_effective_target();
        let rev = self.mods_rev;
        let svc = Arc::clone(&self.service);
        let cache = Arc::clone(&self.preview_cache);
        self.thumb_loading = true;
        self.push_task(cx.spawn(async move |this, cx| {
            let mut batch = Vec::with_capacity(names.len());
            for (ix, name) in names {
                let svc = Arc::clone(&svc);
                let target = target.clone();
                let cache = Arc::clone(&cache);
                batch.push(cx.background_executor().spawn(async move {
                    let img = svc
                        .mod_preview_path(&target, &name)
                        .ok()
                        .and_then(|path| cache.load(&path, false))
                        .map(|(image, _, _)| image);
                    (ix, img)
                }));
            }
            let mut results = Vec::with_capacity(batch.len());
            for task in batch {
                results.push(task.await);
            }
            this.update(cx, |this, cx| {
                this.thumb_loading = false;
                if rev == this.mods_rev && target == this.mods_effective_target() {
                    let changed = results.iter().any(|(_, img)| img.is_some());
                    this.thumbs.extend(results);
                    if changed && this.page == Page::Mods {
                        this.mods_viewport.update(cx, |_, cx| cx.notify());
                    }
                }
                this.load_thumbs(cx);
            })
            .ok();
        }));
    }
}
