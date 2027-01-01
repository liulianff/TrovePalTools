//! hosts 加速、启动自检 / ETW 抓拍、验证码反代、旧版清理与缓存统计。

use super::*;

impl AppShell {
    pub(crate) fn refresh_game_running(&mut self) {
        self.game_running = self.service.game_running();
    }

    /// 后台刷新「游戏是否在运行」，回来后只更新展示状态。
    /// 切页不再为一次进程快照冻住 18ms。
    pub(crate) fn refresh_game_running_bg(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let running = cx
                .background_executor()
                .spawn(async move { svc.game_running() })
                .await;
            this.update(cx, |this, cx| {
                if this.game_running != running {
                    this.game_running = running;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// 后台刷新启动加速与验证码反代状态，避免出窗前在 UI 线程同步枚举证书库和读取 hosts。
    pub(crate) fn refresh_launch_status_bg(&mut self, cx: &mut Context<Self>) {
        self.push_task(cx.spawn(async move |this, cx| {
            let (hosts_status, cert_installed, residual) = cx
                .background_executor()
                .spawn(async {
                    (
                        trovepal_core::hosts::read_status(),
                        trovepal_core::captcha_proxy::cert_installed(),
                        trovepal_core::captcha_proxy::residual(),
                    )
                })
                .await;
            this.update(cx, |this, cx| {
                let changed = this.hosts_status != hosts_status
                    || this.captcha_cert_installed != cert_installed
                    || this.captcha_residual != residual;
                this.hosts_status = hosts_status;
                this.captcha_cert_installed = cert_installed;
                this.captcha_residual = residual;
                if changed {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    // ---------------------------------------------------------------- hosts 加速 / 启动 Glyph

    /// 把一次探测结果写进配置（IP/时间/速率），供 hosts 块与状态展示复用。
    fn save_hosts_detection(&mut self, d: &trovepal_core::hosts::Detection) -> Result<(), String> {
        let mut cfg = self.cfg.clone();
        cfg.hosts_accel_ip = d.ip.clone();
        cfg.hosts_accel_at = trovepal_core::util::now_unix();
        cfg.hosts_accel_kbps = (d.mbps * 1000.0).round() as i64;
        self.service.save_config(cfg.clone())?;
        self.cfg = cfg;
        self.hosts_last = Some(d.clone());
        Ok(())
    }

    /// 只启动 Glyph，不做任何加速。
    pub(crate) fn launch_diag_run_bg(&mut self, cx: &mut Context<Self>) {
        if self.launch_diag_busy {
            return;
        }
        self.launch_diag_busy = true;
        cx.notify();
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let report = cx
                .background_executor()
                .spawn(async move {
                    let dir = svc.game_dir().unwrap_or_default();
                    trovepal_core::launch_diag::run(&dir)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.launch_diag_busy = false;
                let msg = i18n::t(if report.has_fail() {
                    "launch.diag.toast.hasFail"
                } else if report.has_warn() {
                    "launch.diag.toast.hasWarn"
                } else {
                    "launch.diag.toast.allOk"
                });
                let tone = if report.has_fail() {
                    crate::overlay::Tone::Danger
                } else if report.has_warn() {
                    crate::overlay::Tone::Warn
                } else {
                    crate::overlay::Tone::Success
                };
                this.launch_diag_report = Some(report);
                this.launch_driver_backups = trovepal_core::launch_diag::list_backed_up_drivers();
                this.push_toast(msg, tone, cx);
                cx.notify();
            });
        });
        task.detach();
    }

    pub(crate) fn ask_disable_conflict_drivers(
        &mut self,
        names: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.launch_driver_busy || names.is_empty() {
            return;
        }
        let details = names
            .iter()
            .filter_map(|n| trovepal_core::launch_diag::canonical_conflict_driver(n))
            .map(|s| {
                i18n::tf(
                    "launch.diag.driver.disableLine",
                    &[s.name.to_string(), s.label(), s.side_effect()],
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let count = names.len().to_string();
        let title = i18n::t("launch.diag.driver.confirmDisableTitle");
        let text = i18n::tf("launch.diag.driver.confirmDisableBody", &[count, details]);
        let ok = i18n::t("launch.diag.driver.confirmDisableOk");
        self.ask_confirm(
            title,
            text,
            ok,
            true,
            Box::new(move |this, cx| this.launch_disable_drivers_bg(names, cx)),
            cx,
        );
    }

    fn launch_disable_drivers_bg(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        if self.launch_driver_busy || names.is_empty() {
            return;
        }
        self.launch_driver_busy = true;
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::launch_diag::disable_conflict_drivers(&names) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.launch_driver_busy = false;
                this.launch_driver_backups = trovepal_core::launch_diag::list_backed_up_drivers();
                let ok_count = res.items.iter().filter(|i| i.ok).count();
                if let Some(err) = res.error.as_deref() {
                    this.push_toast(err.to_string(), crate::overlay::Tone::Warn, cx);
                } else if res.needs_reboot {
                    this.launch_driver_reboot_notice =
                        Some(i18n::t("launch.diag.driver.rebootNoticeDisable"));
                    this.push_toast(
                        i18n::tf(
                            "launch.diag.driver.disabledReboot",
                            &[ok_count.to_string()],
                        ),
                        crate::overlay::Tone::Warn,
                        cx,
                    );
                } else {
                    this.push_toast(
                        i18n::tf(
                            "launch.diag.driver.disabledImmediate",
                            &[ok_count.to_string()],
                        ),
                        crate::overlay::Tone::Success,
                        cx,
                    );
                }
                if this.launch_diag_report.is_some() {
                    this.launch_diag_run_bg(cx);
                } else {
                    cx.notify();
                }
            });
        });
        task.detach();
    }

    pub(crate) fn ask_restore_conflict_drivers(
        &mut self,
        names: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if self.launch_driver_busy {
            return;
        }
        let targets: Vec<_> = if names.is_empty() {
            self.launch_driver_backups.clone()
        } else {
            self.launch_driver_backups
                .iter()
                .filter(|b| names.iter().any(|n| n.eq_ignore_ascii_case(&b.name)))
                .cloned()
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        let details = targets
            .iter()
            .map(|b| {
                let label = trovepal_core::launch_diag::canonical_conflict_driver(&b.name)
                    .map(|s| s.label())
                    .unwrap_or_else(|| b.label.clone());
                i18n::tf(
                    "launch.diag.driver.restoreLine",
                    &[
                        b.name.clone(),
                        label,
                        trovepal_core::launch_diag::start_type_label(b.original_start),
                    ],
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let count = targets.len().to_string();
        let title = i18n::t("launch.diag.driver.confirmRestoreTitle");
        let text = i18n::tf("launch.diag.driver.confirmRestoreBody", &[count, details]);
        let ok = i18n::t("launch.diag.driver.confirmRestoreOk");
        self.ask_confirm(
            title,
            text,
            ok,
            false,
            Box::new(move |this, cx| this.launch_restore_drivers_bg(names, cx)),
            cx,
        );
    }

    fn launch_restore_drivers_bg(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        if self.launch_driver_busy {
            return;
        }
        self.launch_driver_busy = true;
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::launch_diag::restore_conflict_drivers(&names) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.launch_driver_busy = false;
                this.launch_driver_backups = trovepal_core::launch_diag::list_backed_up_drivers();
                let ok_count = res.items.iter().filter(|i| i.ok).count();
                if let Some(err) = res.error.as_deref() {
                    this.push_toast(err.to_string(), crate::overlay::Tone::Warn, cx);
                } else {
                    if res.needs_reboot {
                        this.launch_driver_reboot_notice =
                            Some(i18n::t("launch.diag.driver.rebootNoticeRestore"));
                    }
                    this.push_toast(
                        i18n::tf("launch.diag.driver.restoredOk", &[ok_count.to_string()]),
                        crate::overlay::Tone::Success,
                        cx,
                    );
                }
                if this.launch_diag_report.is_some() {
                    this.launch_diag_run_bg(cx);
                } else {
                    cx.notify();
                }
            });
        });
        task.detach();
    }

    pub(crate) fn open_driver_backup_dir(&mut self, cx: &mut Context<Self>) {
        let dir = trovepal_core::launch_diag::backup_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.push_toast(
                i18n::tf("launch.diag.driver.openBackupFailed", &[e.to_string()]),
                crate::overlay::Tone::Danger,
                cx,
            );
            return;
        }
        if let Err(e) = trovepal_core::native::open_with_default(&dir) {
            self.push_toast(
                i18n::tf("launch.diag.driver.openBackupFailed", &[e.to_string()]),
                crate::overlay::Tone::Danger,
                cx,
            );
        }
    }

    pub(crate) fn launch_diag_clear(&mut self, cx: &mut Context<Self>) {
        self.launch_diag_report = None;
        self.launch_etw_result = None;
        self.launch_etw_ta = None;
        self.launch_etw_expanded = false;
        self.launch_verify_result = None;
        self.launch_driver_reboot_notice = None;
        self.push_toast(
            i18n::t("launch.diag.toast.cleared"),
            crate::overlay::Tone::Info,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn ensure_launch_etw_ta(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(etw) = &self.launch_etw_result else {
            self.launch_etw_ta = None;
            return;
        };
        if etw.lines.is_empty() {
            self.launch_etw_ta = None;
            return;
        }
        let text = etw.lines.join("\n");
        let state = cx.new(|cx| {
            let mut st = gpui_kit::base::input::EditorState::new(window, cx).default_value(text);
            st.set_readonly(true, cx);
            st.set_soft_wrap(true, window, cx);
            st
        });
        self.launch_etw_ta = Some(state);
    }

    pub(crate) fn launch_verify_conclusion_bg(&mut self, cx: &mut Context<Self>) {
        if self.launch_verify_busy {
            return;
        }
        self.launch_verify_busy = true;
        self.push_toast(
            i18n::t("launch.diag.toast.verifying"),
            crate::overlay::Tone::Info,
            cx,
        );
        cx.notify();
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let dir = svc.game_dir().unwrap_or_default();
                    trovepal_core::launch_diag::verify_conclusion(&dir)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.launch_verify_busy = false;
                let tone = if res.trove_can_start {
                    crate::overlay::Tone::Success
                } else {
                    crate::overlay::Tone::Warn
                };
                this.push_toast(res.summary.clone(), tone, cx);
                this.launch_verify_result = Some(res);
                cx.notify();
            });
        });
        task.detach();
    }

    pub(crate) fn launch_etw_stop(&mut self, cx: &mut Context<Self>) {
        if let Some(sf) = &self.launch_etw_stop_file {
            let _ = std::fs::write(sf, b"stop");
            self.push_toast(
                i18n::t("launch.diag.toast.stoppingCapture"),
                crate::overlay::Tone::Info,
                cx,
            );
            cx.notify();
        }
    }

    pub(crate) fn launch_etw_capture_bg(&mut self, cx: &mut Context<Self>) {
        if self.launch_etw_busy {
            return;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let stop_file = std::env::temp_dir().join(format!(
            "trovepal-etw-stop-{}-{stamp}.flag",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&stop_file);
        self.launch_etw_stop_file = Some(stop_file.clone());
        self.launch_etw_busy = true;
        self.launch_verify_result = None;
        self.launch_etw_result = None;
        self.launch_etw_ta = None;
        self.push_toast(
            i18n::t("launch.diag.toast.preparingCapture"),
            crate::overlay::Tone::Info,
            cx,
        );
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let sf = stop_file.clone();
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::launch_diag::capture_xigncode_etw(60, Some(&sf)) })
                .await;
            let _ = std::fs::remove_file(&stop_file);
            let _ = this.update(cx, |this, cx| {
                this.launch_etw_busy = false;
                this.launch_etw_stop_file = None;
                if let Some(err) = res.error.as_deref() {
                    this.push_toast(err.to_string(), crate::overlay::Tone::Warn, cx);
                } else {
                    this.push_toast(
                        i18n::tf(
                            "launch.diag.toast.captureDone",
                            &[
                                res.duration_secs.to_string(),
                                res.matched_events.to_string(),
                            ],
                        ),
                        crate::overlay::Tone::Success,
                        cx,
                    );
                }
                this.launch_etw_result = Some(res);
                this.launch_etw_ta = None;
                this.launch_etw_expanded = false;
                cx.notify();
            });
        });
        task.detach();
    }

    pub(crate) fn launch_glyph_bg(&mut self, cx: &mut Context<Self>) {
        if self.game_running {
            self.push_toast(i18n::t("toast.gameRunning"), crate::overlay::Tone::Info, cx);
            return;
        }
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let launch = cx
                .background_executor()
                .spawn(async move {
                    let dir = svc.game_dir().ok();
                    dir.as_deref().map(trovepal_core::launch::launch)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match launch {
                    Some(Ok(trovepal_core::launch::LaunchOutcome::GlyphStarted(_))) => this
                        .push_toast(i18n::t("toast.launchGlyph"), crate::overlay::Tone::Success, cx),
                    Some(Ok(trovepal_core::launch::LaunchOutcome::GlyphAlreadyRunning)) => this
                        .push_toast(
                            i18n::t("toast.launchGlyphRunning"),
                            crate::overlay::Tone::Info,
                            cx,
                        ),
                    Some(Ok(trovepal_core::launch::LaunchOutcome::GameAlreadyRunning)) => this
                        .push_toast(i18n::t("toast.gameRunning"), crate::overlay::Tone::Info, cx),
                    Some(Err(e)) if e.contains("取消") => this.push_toast(
                        i18n::t("toast.launchAdminCancelled"),
                        crate::overlay::Tone::Info,
                        cx,
                    ),
                    Some(Err(e)) => this.push_toast(
                        i18n::tf("toast.launchFail", &[e]),
                        crate::overlay::Tone::Danger,
                        cx,
                    ),
                    None => this.push_toast(
                        i18n::t("toast.launchNoDir"),
                        crate::overlay::Tone::Warn,
                        cx,
                    ),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    /// 游戏更新组件是否已生效（hosts 块）。
    pub(crate) fn game_update_active(&self) -> bool {
        self.hosts_status.applied && !self.hosts_status.uu_conflict
    }

    /// 谷歌验证码组件是否已生效（helper 已拉起）。
    pub(crate) fn captcha_active(&self) -> bool {
        self.captcha_ui.is_on() || self.captcha_want_on
    }

    pub(crate) fn accel_active(&self) -> bool {
        self.game_update_active() || self.captcha_active()
    }

    fn save_accel_selection(&mut self, game: bool, captcha: bool, cx: &mut Context<Self>) {
        if self.accel_active() || self.captcha_busy || self.hosts_busy {
            return;
        }
        if self.cfg.accel_game_update == game && self.cfg.accel_captcha == captcha {
            return;
        }
        let mut cfg = self.cfg.clone();
        cfg.accel_game_update = game;
        cfg.accel_captcha = captcha;
        match self.service.save_config(cfg.clone()) {
            Ok(_) => {
                self.cfg = cfg;
                cx.notify();
            }
            Err(e) => self.push_toast(
                i18n::tf("toast.accelModeSaveFail", &[e]),
                crate::overlay::Tone::Warn,
                cx,
            ),
        }
    }

    /// 勾选/取消「游戏更新」：只记录选择，不立即应用。
    pub(crate) fn set_accel_game_selected(&mut self, on: bool, cx: &mut Context<Self>) {
        let captcha = self.cfg.accel_captcha;
        self.save_accel_selection(on, captcha, cx);
    }

    /// 勾选/取消「谷歌验证码」：只记录选择，不立即启动。
    pub(crate) fn set_accel_captcha_selected(&mut self, on: bool, cx: &mut Context<Self>) {
        let game = self.cfg.accel_game_update;
        self.save_accel_selection(game, on, cx);
    }

    /// 「加速服务」总勾选框 = 全选/全不选，只改选择。
    pub(crate) fn set_accel_all_selected(&mut self, on: bool, cx: &mut Context<Self>) {
        self.save_accel_selection(on, on, cx);
    }

    /// 右侧按钮：按已勾选组件开始加速；运行中则停止。
    pub(crate) fn accelerate_toggle_bg(&mut self, cx: &mut Context<Self>) {
        if self.hosts_busy || self.captcha_busy {
            return;
        }
        if self.accel_active() {
            let game_on = self.game_update_active();
            let captcha_on = self.captcha_active();
            if captcha_on {
                self.accelerate_off_bg(cx);
            }
            if game_on {
                self.hosts_remove_bg(cx);
            }
            return;
        }
        match (self.cfg.accel_game_update, self.cfg.accel_captcha) {
            (true, true) => self.accelerate_on_bg(cx),
            (true, false) => self.hosts_apply_bg(cx),
            (false, true) => self.captcha_start_bg(cx),
            (false, false) => {}
        }
    }

    /// 只开启谷歌验证码：不写 CDN hosts，也不启动 Glyph。
    fn captcha_start_bg(&mut self, cx: &mut Context<Self>) {
        if self.hosts_busy || self.captcha_busy {
            return;
        }
        match trovepal_core::captcha_proxy::start() {
            Ok(()) => {
                self.captcha_want_on = true;
                self.captcha_busy = true;
                self.captcha_action_at = Some(Instant::now());
                self.push_toast(
                    i18n::t("toast.accelCaptchaOn"),
                    crate::overlay::Tone::Success,
                    cx,
                );
            }
            Err(e) if e.contains("取消") => self.push_toast(
                i18n::t("toast.captchaCancelled"),
                crate::overlay::Tone::Info,
                cx,
            ),
            Err(e) => self.push_toast(
                i18n::tf("toast.captchaFail", &[e]),
                crate::overlay::Tone::Danger,
                cx,
            ),
        }
        cx.notify();
    }

    fn accelerate_on_bg(&mut self, cx: &mut Context<Self>) {
        if self.hosts_status.uu_conflict {
            self.push_toast(i18n::t("toast.hostsUuSkip"), crate::overlay::Tone::Warn, cx);
            return;
        }
        let svc = Arc::clone(&self.service);
        let cfg = self.cfg.clone();
        let prefer = {
            let cached = cfg.hosts_accel_ip.trim();
            if !cached.is_empty() {
                Some(cached.to_string())
            } else {
                let st = trovepal_core::hosts::read_status();
                if st.applied && !st.ip.is_empty() {
                    Some(st.ip)
                } else {
                    None
                }
            }
        };
        self.hosts_busy = true;
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut detection = None;
                    let mut detect_err = None;
                    if let Ok(dir) = svc.game_dir() {
                        match trovepal_core::hosts::detect_best_ip(&dir, prefer.as_deref()) {
                            Ok(d) => detection = Some(d),
                            Err(e) => detect_err = Some(e),
                        }
                    }
                    let ip = detection.as_ref().map(|d| d.ip.clone()).or_else(|| {
                        let last = cfg.hosts_accel_ip.trim();
                        if last.is_empty() {
                            None
                        } else {
                            Some(last.to_string())
                        }
                    });
                    // 一次 UAC：helper 先写 CDN hosts，再启动验证码代理；不启动 Glyph
                    let captcha = trovepal_core::captcha_proxy::start_with_cdn(ip.as_deref());
                    (detection, ip, captcha, detect_err)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.hosts_busy = false;
                let (detection, ip, captcha, detect_err) = res;
                if let Some(d) = &detection {
                    if let Err(e) = this.save_hosts_detection(d) {
                        this.push_toast(e, crate::overlay::Tone::Warn, cx);
                    }
                }
                if let Some(e) = detect_err {
                    this.push_toast(
                        i18n::tf("toast.hostsFail", &[e]),
                        crate::overlay::Tone::Warn,
                        cx,
                    );
                }
                match captcha {
                    Ok(()) => {
                        this.captcha_want_on = true;
                        this.captcha_busy = true;
                        this.captcha_action_at = Some(Instant::now());
                        if let Some(ip) = ip {
                            let rate = detection
                                .as_ref()
                                .map(|d| format!("{:.1}", d.mbps))
                                .unwrap_or_default();
                            this.push_toast(
                                i18n::tf("toast.accelOnNode", &[ip, rate]),
                                crate::overlay::Tone::Success,
                                cx,
                            );
                        } else {
                            this.push_toast(
                                i18n::t("toast.accelOn"),
                                crate::overlay::Tone::Success,
                                cx,
                            );
                        }
                    }
                    Err(e) if e.contains("取消") => this.push_toast(
                        i18n::t("toast.hostsCancelled"),
                        crate::overlay::Tone::Info,
                        cx,
                    ),
                    Err(e) => this.push_toast(
                        i18n::tf("toast.captchaFail", &[e]),
                        crate::overlay::Tone::Danger,
                        cx,
                    ),
                }
                this.hosts_status = trovepal_core::hosts::read_status();
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn accelerate_off_bg(&mut self, cx: &mut Context<Self>) {
        let helper_live = self.captcha_ui.is_on()
            || self.captcha_want_on
            || trovepal_core::captcha_proxy::read_status().active();
        if helper_live {
            // helper 退出只撤验证码块；CDN hosts 由「游戏更新」子项单独管理
            self.captcha_want_on = false;
            self.captcha_busy = true;
            self.captcha_action_at = Some(Instant::now());
            trovepal_core::captcha_proxy::request_stop();
            cx.notify();
            return;
        }
        // 没有 helper（残留）：提权清理验证码 + CDN 两个块（通常是总开关全关）
        self.captcha_busy = true;
        self.captcha_action_at = Some(Instant::now());
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::captcha_proxy::cleanup_elevated() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.captcha_busy = false;
                this.captcha_action_at = None;
                match res {
                    Ok(()) => {
                        this.hosts_status = trovepal_core::hosts::read_status();
                        this.captcha_residual = trovepal_core::captcha_proxy::residual();
                        this.push_toast(
                            i18n::t("toast.accelOff"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(
                        i18n::tf("toast.captchaFail", &[e]),
                        crate::overlay::Tone::Warn,
                        cx,
                    ),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    /// 设置页「立即检测」：只更新配置里的 IP/速率，不写 hosts。
    pub(crate) fn hosts_detect_bg(&mut self, cx: &mut Context<Self>) {
        if self.hosts_busy {
            return;
        }
        let svc = Arc::clone(&self.service);
        self.hosts_busy = true;
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let dir = svc.game_dir().map_err(|e| e.to_string())?;
                    trovepal_core::hosts::detect_best_ip(&dir, None)
                })
                .await;
            this.update(cx, |this, cx| {
                this.hosts_busy = false;
                match res {
                    Ok(d) => {
                        if let Err(e) = this.save_hosts_detection(&d) {
                            this.push_toast(e, crate::overlay::Tone::Warn, cx);
                        } else {
                            this.push_toast(
                                i18n::tf(
                                    "toast.hostsDetected",
                                    &[d.ip.clone(), format!("{:.1}", d.mbps)],
                                ),
                                crate::overlay::Tone::Success,
                                cx,
                            );
                        }
                    }
                    Err(e) => this.push_toast(
                        i18n::tf("toast.hostsFail", &[e]),
                        crate::overlay::Tone::Danger,
                        cx,
                    ),
                }
                this.hosts_status = trovepal_core::hosts::read_status();
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 仅更新模式「开启加速」：有缓存 IP 就直接写，没有先探测。
    pub(crate) fn hosts_apply_bg(&mut self, cx: &mut Context<Self>) {
        if self.hosts_busy {
            return;
        }
        let svc = Arc::clone(&self.service);
        let cached = self.cfg.hosts_accel_ip.trim().to_string();
        self.hosts_busy = true;
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut detection = None;
                    let mut ip = cached;
                    if ip.is_empty() {
                        let dir = svc.game_dir().map_err(|e| e.to_string())?;
                        let d = trovepal_core::hosts::detect_best_ip(&dir, None)?;
                        ip = d.ip.clone();
                        detection = Some(d);
                    }
                    let st = trovepal_core::hosts::ensure_applied(&ip);
                    Ok::<_, String>((detection, ip, st))
                })
                .await;
            this.update(cx, |this, cx| {
                this.hosts_busy = false;
                match res {
                    Ok((detection, ip, st)) => {
                        if let Some(d) = &detection {
                            let _ = this.save_hosts_detection(d);
                        }
                        match st {
                            Ok(_) => {
                                let rate = detection
                                    .as_ref()
                                    .map(|d| format!("{:.1}", d.mbps))
                                    .or_else(|| {
                                        if this.cfg.hosts_accel_ip == ip
                                            && this.cfg.hosts_accel_kbps > 0
                                        {
                                            Some(format!(
                                                "{:.1}",
                                                this.cfg.hosts_accel_kbps as f64 / 1000.0
                                            ))
                                        } else {
                                            None
                                        }
                                    });
                                if let Some(rate) = rate {
                                    this.push_toast(
                                        i18n::tf("toast.hostsApplied", &[ip, rate]),
                                        crate::overlay::Tone::Success,
                                        cx,
                                    );
                                } else {
                                    this.push_toast(
                                        i18n::tf("toast.hostsAppliedPlain", &[ip]),
                                        crate::overlay::Tone::Success,
                                        cx,
                                    );
                                }
                            }
                            Err(trovepal_core::hosts::HostsError::UuConflict) => this.push_toast(
                                i18n::t("toast.hostsUuSkip"),
                                crate::overlay::Tone::Warn,
                                cx,
                            ),
                            Err(e) => this.push_toast(
                                i18n::tf("toast.hostsFail", &[e.to_string()]),
                                crate::overlay::Tone::Danger,
                                cx,
                            ),
                        }
                    }
                    Err(e) => this.push_toast(
                        i18n::tf("toast.hostsFail", &[e]),
                        crate::overlay::Tone::Danger,
                        cx,
                    ),
                }
                this.hosts_status = trovepal_core::hosts::read_status();
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 「还原」/仅更新模式关闭：删除我们的 hosts 块（UU 接管时拒绝）。
    pub(crate) fn hosts_remove_bg(&mut self, cx: &mut Context<Self>) {
        if self.hosts_busy {
            return;
        }
        self.hosts_busy = true;
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::hosts::remove_elevated() })
                .await;
            this.update(cx, |this, cx| {
                this.hosts_busy = false;
                match res {
                    Ok(_) => this.push_toast(
                        i18n::t("toast.hostsRemoved"),
                        crate::overlay::Tone::Success,
                        cx,
                    ),
                    Err(trovepal_core::hosts::HostsError::UuConflict) => this.push_toast(
                        i18n::t("toast.hostsUuSkip"),
                        crate::overlay::Tone::Warn,
                        cx,
                    ),
                    Err(e) => this.push_toast(
                        i18n::tf("toast.hostsFail", &[e.to_string()]),
                        crate::overlay::Tone::Danger,
                        cx,
                    ),
                }
                this.hosts_status = trovepal_core::hosts::read_status();
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    // ---------------------------------------------------------------- 网站验证码反代

    /// 每 tick 对齐 helper 状态文件；返回是否需要重绘。
    pub(super) fn captcha_tick(&mut self, cx: &mut Context<Self>) -> bool {
        use trovepal_core::captcha_proxy;

        let st = captcha_proxy::read_status();
        let cert_installed = captcha_proxy::cert_installed();
        let cert_changed = cert_installed != self.captcha_cert_installed;
        self.captcha_cert_installed = cert_installed;
        let residual = captcha_proxy::residual();
        let prev = self.captcha_ui.clone();
        let was_busy = self.captcha_busy;

        let mut ui = if st.active() {
            CaptchaUi::Running(st.upstream.clone())
        } else if st.state == "starting" {
            if st.starting_fresh() {
                CaptchaUi::Starting
            } else {
                CaptchaUi::Error(i18n::t("launch.captchaHelperGone"))
            }
        } else if st.state == "error" {
            CaptchaUi::Error(if st.detail.is_empty() {
                i18n::t("launch.captchaErrUnknown")
            } else {
                st.detail.clone()
            })
        } else if st.state == "ready" {
            CaptchaUi::Error(i18n::t("launch.captchaHelperGone"))
        } else if residual {
            CaptchaUi::Error(i18n::t("launch.captchaResidual"))
        } else {
            CaptchaUi::Stopped
        };
        // UAC 还没确认时 helper 尚未写状态文件：保持“启动中”
        if self.captcha_busy && self.captcha_want_on && matches!(ui, CaptchaUi::Stopped) {
            ui = CaptchaUi::Starting;
        }
        self.captcha_ui = ui.clone();
        self.captcha_residual = residual;

        let mut changed = ui != prev || cert_changed;

        if was_busy {
            match &ui {
                // 只有“正在启动”的 busy 才能被 Running 收尾。停止流程中 want_on 已被
                // 置 false，状态文件在 helper 退出前仍是 ready；这里若无条件改回
                // want_on=true，会把待处理的停止请求覆盖掉，表现为“要点两次关闭”。
                CaptchaUi::Running(_) if self.captcha_want_on => {
                    self.captcha_busy = false;
                    self.captcha_action_at = None;
                    changed = true;
                }
                CaptchaUi::Error(e) => {
                    self.captcha_busy = false;
                    self.captcha_want_on = false;
                    self.captcha_action_at = None;
                    self.push_toast(
                        i18n::tf("toast.captchaFail", std::slice::from_ref(e)),
                        crate::overlay::Tone::Danger,
                        cx,
                    );
                    changed = true;
                }
                CaptchaUi::Stopped if !self.captcha_want_on => {
                    self.captcha_busy = false;
                    self.captcha_action_at = None;
                    if !matches!(prev, CaptchaUi::Stopped) {
                        self.push_toast(
                            i18n::t("toast.captchaOff"),
                            crate::overlay::Tone::Info,
                            cx,
                        );
                    }
                    changed = true;
                }
                _ => {}
            }
        } else if let CaptchaUi::Error(e) = &ui {
            if self.captcha_want_on {
                self.captcha_want_on = false;
                changed = true;
            }
            if !matches!(prev, CaptchaUi::Error(_)) {
                self.push_toast(
                    i18n::tf("toast.captchaFail", std::slice::from_ref(e)),
                    crate::overlay::Tone::Danger,
                    cx,
                );
                changed = true;
            }
        }

        // 超时兜底：启动等 UAC 最多 75s；停止 8s；清理(UAC)不设超时
        if self.captcha_busy {
            if let Some(t) = self.captcha_action_at {
                let limit = if self.captcha_want_on {
                    Some(75)
                } else if matches!(ui, CaptchaUi::Running(_)) {
                    Some(8)
                } else {
                    None
                };
                if let Some(secs) = limit {
                    if t.elapsed() > Duration::from_secs(secs) {
                        self.captcha_busy = false;
                        self.captcha_action_at = None;
                        if self.captcha_want_on {
                            self.captcha_want_on = false;
                            self.captcha_ui = CaptchaUi::Error(i18n::t("launch.captchaTimeout"));
                            self.push_toast(
                                i18n::t("toast.captchaTimeout"),
                                crate::overlay::Tone::Warn,
                                cx,
                            );
                        } else {
                            self.push_toast(
                                i18n::t("toast.captchaStopTimeout"),
                                crate::overlay::Tone::Warn,
                                cx,
                            );
                        }
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// 重置持久根证书（需要管理员；删旧证书/旧文件 → 生成并安装新证书）。
    pub(crate) fn captcha_reset_cert_bg(&mut self, cx: &mut Context<Self>) {
        if self.captcha_busy
            || self.captcha_want_on
            || self.captcha_ui.is_on()
            || trovepal_core::captcha_proxy::read_status().active()
        {
            return;
        }
        self.captcha_busy = true;
        self.captcha_action_at = Some(Instant::now());
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::captcha_proxy::reset_cert_elevated() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.captcha_busy = false;
                this.captcha_action_at = None;
                match res {
                    Ok(()) => {
                        this.captcha_cert_installed = true;
                        this.push_toast(
                            i18n::t("toast.captchaCertReset"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(
                        i18n::tf("toast.captchaCertResetFail", &[e]),
                        crate::overlay::Tone::Warn,
                        cx,
                    ),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    /// 卸载持久根证书（需要管理员；helper 删除本机 Root 证书 + ProgramData 目录）。
    pub(crate) fn captcha_uninstall_cert_bg(&mut self, cx: &mut Context<Self>) {
        if self.captcha_busy
            || self.captcha_want_on
            || self.captcha_ui.is_on()
            || trovepal_core::captcha_proxy::read_status().active()
        {
            return;
        }
        self.captcha_busy = true;
        self.captcha_action_at = Some(Instant::now());
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::captcha_proxy::uninstall_cert_elevated() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.captcha_busy = false;
                this.captcha_action_at = None;
                match res {
                    Ok(()) => {
                        this.captcha_cert_installed = false;
                        let _ = std::fs::remove_file(
                            trovepal_core::captcha_proxy::ca_pem_path(),
                        );
                        this.push_toast(
                            i18n::t("toast.captchaCertUninstalled"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(
                        i18n::tf("toast.captchaCertUninstallFail", &[e]),
                        crate::overlay::Tone::Warn,
                        cx,
                    ),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    /// 清理残留（hosts 块/根证书）：短命提权 helper，后台等 UAC。
    pub(crate) fn captcha_cleanup_bg(&mut self, cx: &mut Context<Self>) {
        if self.captcha_busy
            || self.captcha_want_on
            || self.captcha_ui.is_on()
            || trovepal_core::captcha_proxy::read_status().active()
        {
            return;
        }
        self.captcha_busy = true;
        self.captcha_action_at = Some(Instant::now());
        cx.notify();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::captcha_proxy::cleanup_elevated() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.captcha_busy = false;
                this.captcha_action_at = None;
                match res {
                    Ok(()) => {
                        this.captcha_want_on = false;
                        this.captcha_ui = CaptchaUi::Stopped;
                        this.captcha_residual = false;
                        this.push_toast(
                            i18n::t("toast.captchaCleaned"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(
                        i18n::tf("toast.captchaFail", &[e]),
                        crate::overlay::Tone::Warn,
                        cx,
                    ),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    /// 旧版（Inno / 早期 Wails）安装探测：注册表三处 Uninstall 全量枚举，**本机实测 150ms**，
    /// 原来同步跑在切页里 → 点设置页要冻 150ms。改成后台 + TTL 缓存（对齐 mygo 的 15s）。
    pub(crate) fn refresh_legacy_bg(&mut self, cx: &mut Context<Self>, force: bool) {
        const TTL: Duration = Duration::from_secs(15);
        if !force {
            if let Some(t) = self.legacy_at {
                if t.elapsed() < TTL {
                    return;
                }
            }
        }
        // 兜底：正常路径由 update 回调清空；任务被取消/panic 时靠这个超时自愈，
        // 否则探测会永久失效（设置页的旧版安装列表再也不会刷新）。
        const INFLIGHT_TIMEOUT: Duration = Duration::from_secs(20);
        if let Some(t) = self.legacy_inflight {
            if t.elapsed() < INFLIGHT_TIMEOUT {
                return;
            }
        }
        self.legacy_inflight = Some(std::time::Instant::now());
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let (iss, early, residue) = cx
                .background_executor()
                .spawn(async move {
                    let (early, residue) = svc.legacy_probe();
                    (svc.legacy_iss_installs(), early, residue)
                })
                .await;
            this.update(cx, |this, cx| {
                this.legacy_inflight = None;
                this.legacy_at = Some(std::time::Instant::now());
                this.legacy = iss;
                this.legacy_early = early;
                this.legacy_residue = residue;
                this.maybe_self_migrate_or_prompt(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 后台统计 `<appdata>/cache/` 占用，避免在设置页渲染线程同步遍历磁盘。
    pub(crate) fn refresh_cache_usage_bg(&mut self, cx: &mut Context<Self>) {
        if self.cache_clearing {
            return;
        }
        const INFLIGHT_TIMEOUT: Duration = Duration::from_secs(15);
        if let Some(t) = self.cache_usage_inflight {
            if t.elapsed() < INFLIGHT_TIMEOUT {
                return;
            }
        }
        self.cache_usage_inflight = Some(std::time::Instant::now());
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let usage = cx
                .background_executor()
                .spawn(async move { svc.cache_usage() })
                .await;
            this.update(cx, |this, cx| {
                this.cache_usage_inflight = None;
                this.cache_usage = Some(usage);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 后台清空 `<appdata>/cache/` 并同步清理内存预览/目录缩略图缓存。
    pub(crate) fn clear_cache_bg(&mut self, cx: &mut Context<Self>) {
        if self.cache_clearing {
            return;
        }
        self.cache_clearing = true;
        cx.notify();
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { svc.clear_cache() })
                .await;
            this.update(cx, |this, cx| {
                this.cache_clearing = false;
                this.cache_usage_inflight = None;
                match result {
                    Ok(report) => {
                        this.preview_cache.clear();
                        this.catalog.trim_idle_caches(false, this.preview.is_some());
                        this.cache_usage = Some(trovepal_core::appdata::CacheUsage {
                            total_bytes: report.remaining_bytes,
                            file_count: report.remaining_files,
                        });
                        if report.freed_bytes == 0 && report.freed_files == 0 {
                            this.push_toast(
                                i18n::t("toast.cacheAlreadyEmpty"),
                                crate::overlay::Tone::Info,
                                cx,
                            );
                        } else if report.failed_entries > 0 {
                            this.push_toast(
                                i18n::tf(
                                    "toast.cacheClearedPartial",
                                    &[
                                        trovepal_core::appdata::format_bytes(report.freed_bytes),
                                        report.failed_entries.to_string(),
                                    ],
                                ),
                                crate::overlay::Tone::Info,
                                cx,
                            );
                        } else {
                            this.push_toast(
                                i18n::tf(
                                    "toast.cacheCleared",
                                    &[trovepal_core::appdata::format_bytes(report.freed_bytes)],
                                ),
                                crate::overlay::Tone::Success,
                                cx,
                            );
                        }
                    }
                    Err(e) => {
                        this.push_toast(
                            i18n::tf("toast.cacheClearFail", &[e]),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                        this.refresh_cache_usage_bg(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// 残留的处置入口:优先「首跑自迁移」(直升归位,方案3),失败/已尝试过
    /// 再走「清理残留」弹窗。
    pub(crate) fn maybe_self_migrate_or_prompt(&mut self, cx: &mut Context<Self>) {
        if self.confirm.is_some() {
            return;
        }
        // 直升残留 + 从未发起过迁移 → 自动归位:下载 Setup 静默安装到标准位置,
        // 本进程随后被 Setup 换掉,新版本从标准目录拉起。发起即写时间戳:
        // 失败也不反复自动重试(防每次启动都下载),回退到残留清理弹窗。
        if self.legacy_early.is_empty()
            && self.legacy_residue.is_some()
            && self.cfg.self_migrate_at == 0
            && !self.migrate_busy
        {
            self.migrate_busy = true;
            self.cfg.self_migrate_at = trovepal_core::selfmigrate::unix_now();
            // 标记必须锁内直改(见 mark_self_migrated):走整份 save_config 的
            // 启动期快照会被 apply_config 拒绝(busy+active_target 过时),导致
            // 时间戳永远落不了盘、迁移失败后每次启动都重试
            let mark_res = self.service.mark_self_migrated(self.cfg.self_migrate_at);
            trovepal_core::diag::note(
                "migrate",
                format!(
                    "触发自迁移 stamp={} mark={:?} residue_dir={}",
                    self.cfg.self_migrate_at,
                    mark_res,
                    self.legacy_residue.as_ref().map(|r| r.dir.clone()).unwrap_or_default()
                ),
            );
            if let Err(e) = mark_res {
                trovepal_core::diag::warn("migrate", format!("标记迁移时间失败: {e}"));
            }
            self.push_toast(
                i18n::t("legacy.migrating"),
                crate::overlay::Tone::Info,
                cx,
            );
            let base = self.cfg.backend_url.clone();
            let svc = std::sync::Arc::clone(&self.service);
            self.push_task(cx.spawn(async move |this, cx| {
                let res = cx
                    .background_executor()
                    .spawn(async move { svc.run_self_migration(&base) })
                    .await;
                this.update(cx, |this, cx| {
                    this.migrate_busy = false;
                    if let Err(e) = res {
                        // 迁移未发起(版本不一致/下载失败):回退到清理弹窗路径
                        this.push_toast(
                            i18n::tf("toast.migrateFail", &[e]),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                        this.maybe_prompt_legacy_cleanup(cx);
                    }
                    // Ok = 已交棒:Setup 正在安装并将杀掉本进程,这里什么都不做
                })
                .ok();
            }));
            return;
        }
        self.maybe_prompt_legacy_cleanup(cx);
    }

    /// 旧版的启动自动提醒(两种情形,弹过即写盘永久关闭,主页/设置页仍可手动操作):
    /// - 异处旧版 Wails 安装(Setup 全新安装共存场景)→ 弹「卸载旧版」确认(danger);
    /// - 直升残留(应用内升级把旧 exe 覆盖成新程序,旧注册表条目/旧卸载器还在)
    ///   → 弹「清理安装记录」确认(低风险,只删注册表条目与旧卸载器文件)。
    pub(crate) fn maybe_prompt_legacy_cleanup(&mut self, cx: &mut Context<Self>) {
        // 别抢已有弹窗(更新确认/删除确认等),等下次探测刷新再试
        if self.confirm.is_some() {
            return;
        }
        let mut changed = false;
        // 情形 A:异处旧版优先(它才是真「旧应用」)
        if !self.legacy_early.is_empty() && !self.cfg.legacy_prompt_off {
            self.cfg.legacy_prompt_off = true;
            changed = true;
            let dir = self.legacy_early[0].dir.clone();
            let ver = self.legacy_early[0].version.clone();
            self.confirm = Some(ConfirmAsk {
                title: crate::pages::t_or("legacy.autoTitle", "检测到旧版 TrovePal Tools"),
                text: i18n::tf("legacy.autoText", &[ver, dir.clone()]),
                ok: crate::pages::t_or("legacy.autoOk", "卸载旧版"),
                danger: true,
                on_ok: Box::new(move |this, cx| {
                    let dir = dir.clone();
                    this.spawn_action(cx, move |svc| {
                        svc.uninstall_legacy_install(&dir)?;
                        Ok(i18n::t("toast.legacyUninstalled"))
                    });
                }),
            });
        }
        // 情形 B:直升残留(只在没有异处旧版时弹,避免连环弹两层)
        else if !self.cfg.residue_prompt_off {
            if let Some(res) = self.legacy_residue.clone() {
                self.cfg.residue_prompt_off = true;
                changed = true;
                self.confirm = Some(Self::residue_confirm_ask(res));
            }
        }
        if changed {
            let _ = self.service.save_config(self.cfg.clone());
            cx.notify();
        }
    }

    /// 直升残留的确认框(自动弹窗与主页横幅手动触发共用)
    fn residue_confirm_ask(res: trovepal_core::legacy_migrate::LegacyResidue) -> ConfirmAsk {
        let ver = res.version.clone();
        let dir = res.dir.clone();
        ConfirmAsk {
            title: crate::pages::t_or("legacy.residueTitle", "检测到旧版安装记录"),
            text: i18n::tf("legacy.residueText", &[ver, dir]),
            ok: crate::pages::t_or("legacy.residueOk", "清理残留记录"),
            danger: false,
            on_ok: Box::new(move |this, cx| {
                let res = res.clone();
                this.spawn_action(cx, move |svc| {
                    svc.cleanup_legacy_residue(&res)?;
                    Ok(i18n::t("toast.residueCleaned"))
                });
            }),
        }
    }

    /// 主页横幅的「清理旧版安装记录」入口(已取消自动弹窗时仍可手动触发)
    pub(crate) fn ask_cleanup_residue(&mut self, cx: &mut Context<Self>) {
        let Some(res) = self.legacy_residue.clone() else {
            return;
        };
        if self.confirm.is_some() {
            return;
        }
        self.confirm = Some(Self::residue_confirm_ask(res));
        cx.notify();
    }

    pub(crate) fn open_dir_of_mods(&mut self, cx: &mut Context<Self>) {
        // 打开「当前查看目标」的目录(模组页支持临时切换查看,与页内一致)
        if let Err(e) = self.service.open_mods_dir(&self.mods_effective_target()) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
        }
    }

}
