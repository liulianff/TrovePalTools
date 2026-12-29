//! 后台时钟、事件队列消费与系统托盘事件桥接。

use super::*;

impl AppShell {
    // ---------- 后台时钟 ----------

    /// 更新器在后台线程跑，UI 只按固定节奏取事件与状态。
    /// 这样域层不需要知道 GPUI 的存在，也避免跨线程碰 UI 上下文。
    fn clock_interval(&self) -> Duration {
        let active = self.busy
            || self.mods_loading
            || self.mods_reload_at.is_some()
            || !self.toasts.is_empty()
            || self
                .saved_at
                .is_some_and(|t| t.elapsed() < Duration::from_secs(4))
            || matches!(self.app_update_state, AppUpdateState::Installing)
            || self.captcha_busy
            || self.captcha_want_on
            || self.captcha_ui.is_on()
            || !self.catalog.downloading.is_empty()
            || (self.window_visible && self.page == Page::Catalog);
        if active {
            Duration::from_millis(400)
        } else if self.window_visible {
            Duration::from_millis(1500)
        } else {
            Duration::from_millis(2000)
        }
    }

    pub(super) fn start_clock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wake = Arc::clone(&self.wake);
        self.push_task(cx.spawn_in(window, async move |this, cx| {
            loop {
                let interval = this
                    .read_with(cx, |this, _| this.clock_interval())
                    .unwrap_or(Duration::from_millis(1500));
                let w = Arc::clone(&wake);
                let keep_going = cx
                    .background_executor()
                    .spawn(async move { w.wait(interval) })
                    .await;
                if !keep_going {
                    break;
                }
                let alive = this
                    .update_in(cx, |this, window, cx| {
                        this.tick(window, cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        }));
    }

    pub(super) fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut dirty = false;

        // 文件监听跟随模组页「当前查看目标」：进页/临时切换自动重挂,离开页停掉
        let want_watch = if self.page == Page::Mods {
            self.mods_effective_target()
        } else {
            String::new()
        };
        if want_watch != self.watch_target {
            if want_watch.is_empty() {
                self.service.stop_mods_watch();
            } else if let Err(e) = self.service.start_mods_watch(&want_watch) {
                trovepal_core::diag::error("watch", format!("start failed: {e}"));
            }
            if !self.window_visible {
                self.service.suspend_mods_watch();
            }
            self.watch_target = want_watch;
        }

        // 模组下载页：按虚拟列表可见区懒加载缩略图（每 tick 最多 8 张）
        if self.window_visible && self.page == Page::Catalog {
            self.preload_catalog_thumbs(cx);
        }

        let mut config_refresh: Option<String> = None;
        for event in self.service.drain_events() {
            match event {
                Event::State(st) => {
                    self.state = *st;
                    dirty = true;
                }
                Event::NewVersion(v) => {
                    let msg = i18n::tf("notify.newTranslation", std::slice::from_ref(&v));
                    // 窗口在托盘里时弹气泡，点击进主页（对齐 mygo OnClick 跳页）
                    if !trovepal_core::tray::main_window_visible() {
                        trovepal_core::tray::notify_for(
                            trovepal_core::tray::NotifyKind::Translation,
                            &i18n::t("notify.titleTranslation"),
                            &msg,
                        );
                    }
                    dirty = true;
                }
                Event::GameConfirm(v) => {
                    // 更新器等游戏关闭：弹确认窗（对齐 mygo OnGameConfirm → GameConfirmModal）
                    if self.update_wait.is_none() {
                        self.update_wait = Some(crate::prompts::GameWait {
                            version: v,
                            closing: false,
                        });
                    }
                    dirty = true;
                }
                Event::ModConfigChanged(target) => {
                    if target.eq_ignore_ascii_case(&self.mods_effective_target()) {
                        config_refresh = Some(target);
                    }
                }
                Event::ModsChanged(target) => {
                    // 只响应当前查看目标;250ms 防抖合并连续事件(编辑器保存常连发)
                    if target.eq_ignore_ascii_case(&self.mods_effective_target()) {
                        self.mods_reload_at
                            .get_or_insert(std::time::Instant::now());
                        config_refresh = None;
                    }
                }
            }
        }
        if let Some(target) = config_refresh {
            if self.mods_reload_at.is_none() {
                self.refresh_enabled(target, cx);
            }
        }

        let live = self.service.state();
        if live.phase != self.state.phase
            || (live.progress - self.state.progress).abs() > f64::EPSILON
            || live.downloaded_bytes != self.state.downloaded_bytes
            || live.total_bytes != self.state.total_bytes
            || live.current_version != self.state.current_version
            || live.latest_version != self.state.latest_version
            || live.last_check_at != self.state.last_check_at
        {
            self.state = live;
            dirty = true;
        }

        // 应用自更新下载中：进度写在校验锁保护的全局快照里（后台线程），变化才重绘
        if matches!(self.app_update_state, AppUpdateState::Installing) {
            let pr = trovepal_core::selfupdate::install_progress();
            let key = (pr.done, pr.total.unwrap_or(0));
            if key != self.app_update_progress {
                self.app_update_progress = key;
                dirty = true;
            }
        }

        if let Some(t) = self.mods_reload_at {
            if t.elapsed() >= std::time::Duration::from_millis(250) {
                self.mods_reload_at = None;
                self.reload_mods(cx);
                dirty = true;
            }
        }

        // 网站验证码反代：状态文件 + hosts 残留轮询（只在启动页/在途/开启时读盘）
        if (self.page == Page::Launch
            || self.captcha_busy
            || self.captcha_want_on
            || self.captcha_ui.is_on())
            && self.captcha_tick(cx)
        {
            dirty = true;
        }

        if self.expire_toasts() {
            dirty = true;
        }
        self.handle_tray_events(window, cx);
        // 截图钩子：TROVEPAL_FONT=<文件名> 启动即打开该字体的预览
        if !self.demo_font_done {
            if let Ok(file) = std::env::var("TROVEPAL_FONT") {
                if !file.is_empty() {
                    self.demo_font_done = true;
                    self.preview_font(file, cx);
                    dirty = true;
                }
            }
        }
        // 截图钩子：TROVEPAL_LOG=1 启动即推送四类示例 toast 并打开消息记录(E2E)
        if !self.demo_log_done && std::env::var("TROVEPAL_LOG").as_deref() == Ok("1") {
            self.demo_log_done = true;
            self.push_toast(
                i18n::tf("toast.modEnabled", &["demo_arena".to_string()]),
                crate::overlay::Tone::Success,
                cx,
            );
            self.push_toast(i18n::t("toast.motionOff"), crate::overlay::Tone::Warn, cx);
            self.push_toast(i18n::t("toast.manualGameDir"), crate::overlay::Tone::Info, cx);
            self.push_toast(
                "示例错误:这是消息记录里的危险条目".to_string(),
                crate::overlay::Tone::Danger,
                cx,
            );
            self.log_open = true;
            dirty = true;
        }
        if let Some(auth_cb) = trovepal_core::nav::take_pending_auth_callback() {
            self.reveal_main_window(window);
            self.switch_page(Page::Feedback, cx);
            self.complete_desktop_auth_callback(auth_cb, window, cx);
            dirty = true;
        }
        // 第二个实例的转交：显示窗口并跳到它要的页面
        if let Some(target) = trovepal_core::nav::take_pending() {
            self.reveal_main_window(window);
            self.service.resume_mods_watch();
            let page = match target.as_str() {
                "mods" => Some(Page::Mods),
                "catalog" => Some(Page::Catalog),
                "settings" => Some(Page::Settings),
                "about" => Some(Page::About),
                "feedback" => Some(Page::Feedback),
                "main" => Some(Page::Main),
                _ => None,
            };
            if let Some(p) = page {
                self.switch_page(p, cx);
            }
            dirty = true;
        }

        // 设置页语言清单兜底(TROVEPAL_START 直落设置页时不经过 switch_page)
        if self.page == crate::shell::Page::Settings && self.ui_langs.is_empty() {
            self.ui_langs = trovepal_core::i18n::langs();
            dirty = true;
        }
        // 托盘 tooltip = 应用名 - 状态文本（对齐 mygo；状态/语言变化时自动跟上）
        let tip = format!(
            "{} - {}",
            trovepal_core::service::APP_NAME,
            self.state.display_text()
        );
        if tip != self.tray_tip {
            self.tray_tip = tip.clone();
            trovepal_core::tray::set_tooltip(&tip);
        }

        if dirty {
            cx.notify();
        }
    }

    /// 显示并激活主窗口；`window.activate_window()` 确保 `--tray` 隐身启动后
    /// GPUI 延迟保存的 `initial_placement` 能被正确应用。
    fn reveal_main_window(&self, window: &mut Window) {
        window.activate_window();
        trovepal_core::tray::show_main_window();
    }

    /// 托盘菜单与点击：显示窗口、跳设置页、检查更新、退出、气泡跳页。
    fn handle_tray_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let events = trovepal_core::tray::drain();
        if events.is_empty() {
            return;
        }
        for ev in events {
            match ev {
                trovepal_core::tray::TrayEvent::Show => {
                    self.reveal_main_window(window);
                    self.service.resume_mods_watch();
                }
                trovepal_core::tray::TrayEvent::ShowSettings => {
                    self.reveal_main_window(window);
                    self.service.resume_mods_watch();
                    self.switch_page(Page::Settings, cx);
                }
                trovepal_core::tray::TrayEvent::CheckUpdate => {
                    self.reveal_main_window(window);
                    self.service.resume_mods_watch();
                    // 过去在 UI 线程同步 check_now(网络请求),慢网/失败冻整窗
                    self.check_now_bg(cx);
                    self.push_toast(i18n::t("main.checkBtn"), crate::overlay::Tone::Info, cx);
                }
                trovepal_core::tray::TrayEvent::BalloonClick(kind) => {
                    self.reveal_main_window(window);
                    self.service.resume_mods_watch();
                    self.switch_page(
                        match kind {
                            trovepal_core::tray::NotifyKind::Translation => Page::Main,
                            _ => Page::About,
                        },
                        cx,
                    );
                }
                trovepal_core::tray::TrayEvent::Quit => {
                    self.quit_app(cx);
                }
            }
        }
        cx.notify();
    }

    /// 弹窗里确认「关闭游戏并继续」：关进程成功后执行挂起的动作。
    pub(crate) fn confirm_close_game(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = self.game_ask.as_mut() {
            a.closing = true;
        }
        if let Some(a) = self.game_run.as_mut() {
            a.closing = true;
        }
        cx.notify();

        if !self.service.close_game() {
            self.game_ask = None;
            self.game_run = None;
            self.push_toast(
                i18n::t("toast.closeGameFail"),
                crate::overlay::Tone::Danger,
                cx,
            );
            return;
        }
        self.game_running = false;
        let then = self
            .game_ask
            .take()
            .map(|a| a.then)
            .or_else(|| self.game_run.take().map(|a| a.then));
        if let Some(f) = then {
            f(self, cx);
        }
        cx.notify();
    }

}
