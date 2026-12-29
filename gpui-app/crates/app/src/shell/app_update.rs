//! 应用自更新、主题偏好、界面语言切换与输入框占位符刷新。

use super::*;

impl AppShell {
    pub(crate) fn accept_app_update(&mut self, cx: &mut Context<Self>) {
        let forced = matches!(self.update_ask.as_ref(), Some(a) if a.forced);
        if !forced {
            self.update_ask = None;
        }
        self.install_app_update(cx);
    }

    /// 后台静默检查应用更新：不弹 toast，只在托盘隐藏且有更新时发气泡。
    pub(super) fn spawn_app_update_bg_check(&mut self, cx: &mut Context<Self>) {
        if self.app_update_bg_busy
            || matches!(
                self.app_update_state,
                AppUpdateState::Checking | AppUpdateState::Installing
            )
        {
            return;
        }
        self.app_update_bg_busy = true;
        self.last_app_update_check = Some(Instant::now());
        let base = self.cfg.backend_url.clone();
        let channel = trovepal_core::selfupdate::UpdateChannel::parse(&self.cfg.update_channel);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    trovepal_core::selfupdate::check_channel(
                        &base,
                        channel,
                        trovepal_core::service::APP_VERSION,
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                this.app_update_bg_busy = false;
                // 手动检查/安装进行中：让它们写最终状态，后台结果丢弃
                if matches!(
                    this.app_update_state,
                    AppUpdateState::Checking | AppUpdateState::Installing
                ) {
                    return;
                }
                if let Ok(Some(upd)) = res {
                    // 运行期间如果又出了更高版本，替换掉待安装的旧清单
                    let newer = this.app_update.as_ref().is_none_or(|cur| {
                        trovepal_core::selfupdate::is_newer(&upd.version, &cur.version)
                    });
                    if newer {
                        this.present_app_update(cx, upd, true);
                    }
                }
                // Err / Ok(None)：后台检查保持静默，不改变关于页状态
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 窗口重新激活时的补查，6h 内最多一次。
    pub(super) fn maybe_check_app_update_on_focus(&mut self, cx: &mut Context<Self>) {
        if self.app_update_bg_busy
            || matches!(
                self.app_update_state,
                AppUpdateState::Checking | AppUpdateState::Installing
            )
        {
            return;
        }
        // 首次检查留给启动 30s 后的任务；这里只做运行期间的补查
        let Some(last) = self.last_app_update_check else {
            return;
        };
        if last.elapsed() < APP_UPDATE_FOCUS_MIN {
            return;
        }
        self.spawn_app_update_bg_check(cx);
    }

    /// 检查到新版后的统一分发:auto 静默安装 / forced 不可关闭闸门 / 其余提示。
    /// `notify_tray`=后台检查时窗口收进托盘则弹气泡;手动检查不弹气泡。
    fn present_app_update(
        &mut self,
        cx: &mut Context<Self>,
        upd: trovepal_core::selfupdate::AppUpdate,
        notify_tray: bool,
    ) {
        if notify_tray && !trovepal_core::tray::main_window_visible() {
            trovepal_core::tray::notify_for(
                trovepal_core::tray::NotifyKind::App,
                &i18n::t("notify.titleApp"),
                &i18n::tf("notify.newApp", std::slice::from_ref(&upd.version)),
            );
        }
        self.app_update = Some(upd.clone());
        self.app_update_state = AppUpdateState::Ready;
        trovepal_core::diag::note(
            "appupdate",
            format!(
                "present mode={:?} version={} busy={}",
                upd.mode, upd.version, self.busy
            ),
        );
        match upd.mode {
            trovepal_core::selfupdate::UpdateMode::Auto => {
                if self.busy {
                    // 有动作在跑:保持 Ready 静默(不弹窗),60s 后重试(最多 10 次);
                    // 不能只等"下次检查"——bg check 的 due 间隔是 12h,会拖半天。
                    self.push_toast(
                        i18n::tf("toast.appAutoDeferred", std::slice::from_ref(&upd.version)),
                        crate::overlay::Tone::Info,
                        cx,
                    );
                    let want = upd.version.clone();
                    self.push_task(cx.spawn(async move |this, cx| {
                        for _ in 0..10 {
                            cx.background_executor().timer(Duration::from_secs(60)).await;
                            let done = this
                                .update(cx, |this, cx| {
                                    let still_wanted = matches!(
                                        this.app_update_state,
                                        AppUpdateState::Ready
                                    ) && this
                                        .app_update
                                        .as_ref()
                                        .map(|u| {
                                            u.version == want
                                                && u.mode
                                                    == trovepal_core::selfupdate::UpdateMode::Auto
                                        })
                                        .unwrap_or(false);
                                    if !still_wanted {
                                        return true; // 已被手动安装/被新清单替换:退出等待
                                    }
                                    if this.busy {
                                        return false; // 还忙,下一轮
                                    }
                                    this.install_app_update(cx);
                                    true
                                })
                                .unwrap_or(true);
                            if done {
                                break;
                            }
                        }
                    }));
                } else {
                    self.push_toast(
                        i18n::tf("toast.appAutoInstall", std::slice::from_ref(&upd.version)),
                        crate::overlay::Tone::Info,
                        cx,
                    );
                    self.install_app_update(cx);
                    return;
                }
            }
            trovepal_core::selfupdate::UpdateMode::Forced => {
                self.update_ask = Some(UpdateAsk {
                    version: upd.version.clone(),
                    notes: upd.notes.clone(),
                    expand: false,
                    forced: true,
                });
            }
            _ => {
                self.update_ask = Some(UpdateAsk {
                    version: upd.version.clone(),
                    notes: upd.notes.clone(),
                    expand: false,
                    forced: false,
                });
            }
        }
        cx.notify();
    }

    /// 关于页的「检查更新」：只查清单，不下载。
    pub(crate) fn check_app_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.app_update_state, AppUpdateState::Checking) {
            return;
        }
        self.app_update_state = AppUpdateState::Checking;
        self.last_app_update_check = Some(Instant::now());
        cx.notify();
        let base = self.cfg.backend_url.clone();
        let channel = trovepal_core::selfupdate::UpdateChannel::parse(&self.cfg.update_channel);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    trovepal_core::selfupdate::check_channel(
                        &base,
                        channel,
                        trovepal_core::service::APP_VERSION,
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(Some(upd)) => {
                        // 手动检查时窗口必然在前台,不弹托盘气泡
                        this.present_app_update(cx, upd, false);
                    }
                    Ok(None) => {
                        this.app_update_state = AppUpdateState::Idle;
                        this.push_toast(
                            i18n::t("about.badgeUptodate"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => {
                        this.app_update_state = AppUpdateState::Failed(e.clone());
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 下载 + 验签 + 拉起辅助进程；成功后本进程退出，由辅助进程换文件并重启。
    /// policy.mode = reinstall 时改走「下载 Setup 静默重装」路径(selfmigrate 编排)。
    pub(crate) fn install_app_update(&mut self, cx: &mut Context<Self>) {
        if matches!(self.app_update_state, AppUpdateState::Installing) {
            return; // 防重复触发(强制弹窗下连点/回车)
        }
        let Some(upd) = self.app_update.clone() else {
            self.check_app_update(cx);
            return;
        };
        let reinstall = upd.mode == trovepal_core::selfupdate::UpdateMode::Reinstall;
        trovepal_core::diag::note(
            "appupdate",
            format!("install mode={:?} version={}", upd.mode, upd.version),
        );
        self.app_update_state = AppUpdateState::Installing;
        self.app_update_progress = (0, 0);
        let started = if reinstall {
            i18n::tf("toast.appReinstallStarted", std::slice::from_ref(&upd.version))
        } else {
            i18n::tf("toast.appUpdateStarted", std::slice::from_ref(&upd.version))
        };
        self.push_toast(started, crate::overlay::Tone::Info, cx);
        cx.notify();
        let base = self.cfg.backend_url.clone();
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    if reinstall {
                        svc.run_reinstall_update(&base, &upd.version)
                    } else {
                        trovepal_core::selfupdate::install(&upd)
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        // 辅助进程已在等本进程退出(reinstall 路径 Setup 也会杀本进程),
                        // 这里必须真的退出
                        this.service.stop_mods_watch();
                        trovepal_core::tray::shutdown();
                        cx.quit();
                    }
                    Err(e) => {
                        this.app_update_state = AppUpdateState::Failed(e.clone());
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        cx.notify();
                    }
                }
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 后台跑一次「检查汉化」。
    ///
    /// `check_now` 内部会做网络请求(`get_info`,连接超时 20s)——过去托盘
    /// 「检查更新」与切目标后的补查在 UI 线程同步调它,网络慢/失败时整窗
    /// 冻结。这里挪到后台,状态照旧经事件时钟回到 UI;30s 手动冷却语义
    /// 保留在 `check_now` 内部(冷却中返回 "busy",不产生状态变化)。
    pub(crate) fn check_now_bg(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let _outcome = cx
                .background_executor()
                .spawn(async move { svc.check_now() })
                .await;
            this.update(cx, |this, cx| {
                this.state = this.service.state();
                cx.notify();
            })
            .ok();
        }));
    }


    #[allow(dead_code)]
    pub(crate) fn set_skin(&mut self, skin: crate::theme::Skin, cx: &mut Context<Self>) {
        self.skin = skin;
        crate::theme::save_skin(skin);
        crate::theme::apply_prefs(cx, &self.theme_prefs, self.cfg.theme != "light");
        cx.notify();
    }

    /// 开始拖拽二维色盘或彩虹条：立即更新一次，并启动 16ms 全局光标追踪（支持拖出窗口外）。
    pub(crate) fn start_picker_drag(
        &mut self,
        mode: u8,
        win_x: gpui_kit::Pixels,
        win_y: gpui_kit::Pixels,
        window: &gpui_kit::Window,
        cx: &mut Context<Self>,
    ) {
        self.picker_drag = mode;
        if mode == 1 {
            if let Some(b) = self.picker_bounds.sv.get() {
                let (ns, nv) = crate::color_wheel::sv_from_point(b, win_x, win_y);
                self.update_picker_hsv(self.picker_hsv.0, ns, nv, false, cx);
            }
        } else if mode == 2 {
            if let Some(b) = self.picker_bounds.hue.get() {
                let nh = crate::color_wheel::hue_from_point(b, win_x);
                self.update_picker_hsv(nh, self.picker_hsv.1, self.picker_hsv.2, false, cx);
            }
        }

        let Some((start_sx, start_sy)) = crate::color_wheel::screen_cursor_pos() else {
            return;
        };
        let scale = window.scale_factor().max(0.5);
        let start_wx: f32 = win_x.into();
        let start_wy: f32 = win_y.into();
        let sv_bounds = self.picker_bounds.sv.clone();
        let hue_bounds = self.picker_bounds.hue.clone();

        let mut last_pos = Some((start_sx, start_sy));
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let still_down = crate::color_wheel::left_mouse_down();
                let pos = crate::color_wheel::screen_cursor_pos();
                if still_down && pos == last_pos {
                    continue;
                }
                last_pos = pos;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.picker_drag != mode || !still_down {
                            if this.picker_drag == mode {
                                this.picker_drag = 0;
                                crate::theme::save_prefs(&this.theme_prefs);
                                this.saved_at = Some(Instant::now());
                                cx.notify();
                            }
                            return false;
                        }
                        if let Some((sx, sy)) = pos {
                            let wx = px(start_wx + (sx - start_sx) / scale);
                            let wy = px(start_wy + (sy - start_sy) / scale);
                            if mode == 1 {
                                if let Some(b) = sv_bounds.get() {
                                    let (ns, nv) = crate::color_wheel::sv_from_point(b, wx, wy);
                                    this.update_picker_hsv(this.picker_hsv.0, ns, nv, false, cx);
                                }
                            } else if mode == 2 {
                                if let Some(b) = hue_bounds.get() {
                                    let nh = crate::color_wheel::hue_from_point(b, wx);
                                    this.update_picker_hsv(nh, this.picker_hsv.1, this.picker_hsv.2, false, cx);
                                }
                            }
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        self.push_task(task);
    }

    pub(crate) fn update_picker_hsv(
        &mut self,
        h: f32,
        s: f32,
        v: f32,
        persist: bool,
        cx: &mut Context<Self>,
    ) {
        self.picker_hsv = (h.clamp(0.0, 1.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
        let rgb = crate::color_wheel::hsv_to_rgb(self.picker_hsv.0, self.picker_hsv.1, self.picker_hsv.2);
        let hex_str = format!("#{rgb:06X}");
        self.theme_prefs.scheme = crate::theme::AccentScheme::Custom;
        self.theme_prefs.custom_accent = hex_str;
        crate::theme::apply_prefs(cx, &self.theme_prefs, self.cfg.theme != "light");
        if persist {
            crate::theme::save_prefs(&self.theme_prefs);
            self.saved_at = Some(Instant::now());
        }
        cx.notify();
    }

    pub(crate) fn set_accent_scheme(
        &mut self,
        scheme: crate::theme::AccentScheme,
        cx: &mut Context<Self>,
    ) {
        self.theme_prefs.scheme = scheme;
        let dark = self.cfg.theme != "light";
        if scheme != crate::theme::AccentScheme::Custom {
            self.picker_hsv = crate::color_wheel::rgb_to_hsv(scheme.swatch(dark));
        }
        crate::theme::save_prefs(&self.theme_prefs);
        crate::theme::apply_prefs(cx, &self.theme_prefs, dark);
        cx.notify();
    }

    /// 保存关于页填写的可选 GitHub Release 下载加速前缀。
    pub(crate) fn save_github_proxy(&mut self, cx: &mut Context<Self>) {
        let raw = self.github_proxy_input.read(cx).value();
        let normalized = match trovepal_core::selfupdate::validate_github_proxy(&raw) {
            Ok(v) => v,
            Err(_) => {
                self.push_toast(
                    i18n::t("about.githubProxyInvalid"),
                    crate::overlay::Tone::Warn,
                    cx,
                );
                return;
            }
        };
        if self.cfg.github_proxy == normalized {
            return;
        }
        self.cfg.github_proxy = normalized;
        match self.service.save_config(self.cfg.clone()) {
            Ok(_) => {
                self.push_toast(i18n::t("toast.saved"), crate::overlay::Tone::Success, cx);
            }
            Err(e) => {
                self.push_toast(e, crate::overlay::Tone::Danger, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn set_radius_tier(
        &mut self,
        tier: crate::theme::RadiusTier,
        cx: &mut Context<Self>,
    ) {
        self.theme_prefs.radius = tier;
        crate::theme::save_prefs(&self.theme_prefs);
        crate::theme::apply_prefs(cx, &self.theme_prefs, self.cfg.theme != "light");
        cx.notify();
    }

    pub(crate) fn set_font_scale(
        &mut self,
        scale: crate::theme::FontScale,
        cx: &mut Context<Self>,
    ) {
        self.theme_prefs.scale = scale;
        crate::theme::save_prefs(&self.theme_prefs);
        crate::theme::apply_prefs(cx, &self.theme_prefs, self.cfg.theme != "light");
        cx.notify();
    }

    pub(crate) fn reset_theme_prefs(&mut self, cx: &mut Context<Self>) {
        self.theme_prefs = crate::theme::ThemePrefs::default();
        crate::theme::save_prefs(&self.theme_prefs);
        crate::theme::apply_prefs(cx, &self.theme_prefs, self.cfg.theme != "light");
        self.saved_at = Some(Instant::now());
        cx.notify();
    }

    /// 标题栏游戏目标下拉选择菜单（点击外部或 Esc 关闭）。
    pub(crate) fn refresh_input_placeholders(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::pages::t_shared;
        let set_in = |e: &Entity<InputState>, key: &str, w: &mut Window, cx: &mut Context<Self>| {
            e.update(cx, |s, cx| s.set_placeholder(t_shared(key), w, cx));
        };
        let set_ta = |e: &Entity<gpui_kit::component::input::TextareaState>,
                      key: &str,
                      w: &mut Window,
                      cx: &mut Context<Self>| {
            e.update(cx, |s, cx| s.set_placeholder(t_shared(key), w, cx));
        };

        set_in(&self.search, "mods.searchPh", window, cx);
        set_in(&self.custom_live, "settings.customLivePh", window, cx);
        set_in(&self.custom_pts, "settings.customPTSPh", window, cx);
        set_in(&self.github_proxy_input, "about.githubProxyPh", window, cx);
        set_in(&self.gate_path, "gatemodal.pathPh", window, cx);

        set_in(&self.catalog.search, "catalog.searchPh", window, cx);

        set_in(
            &self.feedback.manual_code_input,
            "feedback.auth.manualCodePh",
            window,
            cx,
        );
        set_in(&self.feedback.title_input, "feedback.form.titlePh", window, cx);
        set_ta(
            &self.feedback.content_input,
            "feedback.form.contentPh",
            window,
            cx,
        );
        set_in(
            &self.feedback.contact_input,
            "feedback.form.contactPh",
            window,
            cx,
        );
        set_ta(&self.feedback.reply_input, "feedback.mine.replyPh", window, cx);

        set_in(
            &self.mod_tools.inspect_filter,
            "modtools.fileFilterPh",
            window,
            cx,
        );
        set_in(&self.mod_tools.pack_out, "tools.tmodOutPh", window, cx);
        set_in(&self.mod_tools.name, "tools.tmodName", window, cx);
        set_in(&self.mod_tools.author, "tools.tmodAuthor", window, cx);
        set_in(&self.mod_tools.game_ver, "tools.tmodGameVer", window, cx);
        set_in(&self.mod_tools.tags, "tools.tmodTags", window, cx);
        set_in(&self.mod_tools.notes, "tools.tmodNotes", window, cx);
        set_in(&self.mod_tools.preview_path, "tools.tmodPreview", window, cx);
        set_in(&self.mod_tools.unpack_src, "tools.tmodFilePh", window, cx);
        set_in(&self.mod_tools.unpack_out, "tools.tmodOutPh", window, cx);

        if let Some(tools) = self.tools.clone() {
            tools.update(cx, |page, cx| page.refresh_placeholders(window, cx));
        }
        if let Some(lp) = self.lang_parser.clone() {
            lp.update(cx, |page, cx| page.refresh_placeholders(window, cx));
        }

        #[cfg(feature = "swf")]
        if let Some(swf) = &self.swf {
            let swf = swf.clone();
            swf.update(cx, |ws, cx| ws.refresh_placeholders(window, cx));
        }
    }

    pub(super) fn cycle_ui_lang(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ui_langs.is_empty() {
            self.ui_langs = i18n::langs();
        }
        if self.ui_langs.len() < 2 {
            return;
        }
        let cur = self.cfg.ui_lang.as_str();
        let next_ix = self
            .ui_langs
            .iter()
            .position(|l| l.code == cur)
            .map(|i| (i + 1) % self.ui_langs.len())
            .unwrap_or(0);
        let next_code = self.ui_langs[next_ix].code.clone();
        self.switch_ui_lang(&next_code, window, cx);
    }

    pub(crate) fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        // 当前是暗色就切亮色,反之亦然(apply_theme 的参数语义是「切到亮色?」)
        let light = self.cfg.theme != "light";
        self.apply_theme(light, cx);
    }

    fn apply_theme(&mut self, light: bool, cx: &mut Context<Self>) {
        let mut cfg = self.cfg.clone();
        cfg.theme = if light { "light".to_string() } else { "dark".to_string() };
        crate::theme::apply_prefs(cx, &self.theme_prefs, !light);
        if let Err(e) = self.service.save_config(cfg) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
        }
        self.reload_config();
        cx.notify();
    }
}
