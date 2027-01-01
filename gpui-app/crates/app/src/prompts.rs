//! 弹窗、首启门与 toast。
//!
//! 对应 mygo 的 `internal/view/overlays.go`。状态存在 `AppShell` 上，渲染与行为
//! 都放在这里，`shell.rs` 只负责在根容器上按顺序挂一层。
//!
//! 六个弹窗：退出确认、下载前游戏确认、切语言/字体前游戏确认、危险操作确认、
//! 应用更新提示、首启门（未检测到游戏目录时不可关）。

use std::time::{Duration, Instant};

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::Input,
};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use trovepal_core::{gamedir, i18n};

use crate::overlay::{self, Tone};
use crate::shell::{AppShell, AppUpdateState};

/// 弹窗确认后要执行的后续动作。存成闭包，省掉为每种「待执行」建一个枚举。
pub(crate) type Action = Box<dyn FnOnce(&mut AppShell, &mut Context<AppShell>)>;

/// 下载前发现游戏在运行：确认关游戏再继续。
pub(crate) struct GameAsk {
    pub version: String,
    pub closing: bool,
    pub then: Action,
}

/// 切语言 / 切字体前发现游戏在运行。
pub(crate) struct GameRunAsk {
    pub action: String,
    pub closing: bool,
    pub then: Action,
}

/// 更新器安装期撞上游戏在运行（对齐 mygo GameConfirmModal）：
/// 取消 = CancelGameWait，确认 = 关游戏后放行更新器闸门。
#[derive(Default)]
pub(crate) struct GameWait {
    pub version: String,
    pub closing: bool,
}

/// 危险操作确认（删除字体、卸载旧版安装等）。
pub(crate) struct ConfirmAsk {
    pub title: String,
    pub text: String,
    pub ok: String,
    pub danger: bool,
    pub on_ok: Action,
}

/// 单按钮提示弹窗（如「敬请期待」）。
pub(crate) struct InfoAsk {
    pub title: String,
    pub text: String,
    pub ok: String,
}

/// 应用更新提示。
pub(crate) struct UpdateAsk {
    pub version: String,
    pub notes: String,
    /// 强制更新:弹窗不可关闭(Enter/点外都不生效),只留「立即更新/退出应用」
    pub forced: bool,
}

/// 首启门：一个安装目标都没探测到时不假装正常。
#[derive(Default)]
pub(crate) struct GateState {
    pub open: bool,
    pub busy: bool,
    pub failed: bool,
    /// 手填路径无效（与「自动获取失败」分开提示）
    pub path_invalid: bool,
}

/// 一条 toast（mygo toastView：停留 3440ms，错误 6000ms，离场前 160ms 右移淡出）。
pub(crate) struct Toast {
    id: u64,
    pub text: SharedString,
    pub tone: Tone,
    /// 错误类停留更久（mygo：error 6s）
    pub err: bool,
    pub at: Instant,
}

const TOAST_TTL: Duration = Duration::from_millis(3440);
const TOAST_TTL_ERR: Duration = Duration::from_millis(6000);
/// toast 计时条时长（mygo 底部计时条 3.6s 收缩）
const TOAST_TIMER: Duration = Duration::from_millis(3600);
const TOAST_ENTER: Duration = Duration::from_millis(320);
const TOAST_EXIT: Duration = Duration::from_millis(160);

impl Toast {
    // 进出场随屏幕刷新。中段只有底部细线在收缩，错误通知的计时条
    // 收完后可直接等到离场。其他交互引起的重绘仍按实际时间显示进度。
    fn animation(&self, age: Duration) -> Animation {
        let ttl = self.ttl();
        let animation = Animation::new(ttl);
        let until_exit = ttl.saturating_sub(TOAST_EXIT + age);
        if age < TOAST_ENTER || until_exit.is_zero() {
            animation
        } else if age >= TOAST_TIMER {
            animation.with_max_fps(1. / until_exit.as_secs_f32())
        } else {
            animation.with_max_fps(60.)
        }
    }

    fn ttl(&self) -> Duration {
        if self.err {
            TOAST_TTL_ERR
        } else {
            TOAST_TTL
        }
    }
}

impl AppShell {
    // ---------------------------------------------------------------- 打开

    pub(crate) fn ask_quit(&mut self, cx: &mut Context<Self>) {
        self.quit_open = true;
        cx.notify();
    }

    /// 危险操作统一走这里，避免每处自己拼文案。
    pub(crate) fn ask_confirm(
        &mut self,
        title: impl Into<String>,
        text: impl Into<String>,
        ok: impl Into<String>,
        danger: bool,
        on_ok: Action,
        cx: &mut Context<Self>,
    ) {
        self.confirm = Some(ConfirmAsk {
            title: title.into(),
            text: text.into(),
            ok: ok.into(),
            danger,
            on_ok,
        });
        cx.notify();
    }

    /// 需要「游戏没在跑」的动作：在跑就弹确认，否则直接执行。
    pub(crate) fn run_if_game_closed(
        &mut self,
        action_key: &str,
        then: Action,
        cx: &mut Context<Self>,
    ) {
        // 展示用的 game_running 是后台刷新的，判定前同步取一次准确值（一次进程快照，
        // 发生在用户点按的瞬间，体感无影响），避免"切页 20ms 内点开关"漏掉确认窗。
        self.refresh_game_running();
        if !self.game_running {
            then(self, cx);
            return;
        }
        self.game_run = Some(GameRunAsk {
            action: i18n::t(action_key),
            closing: false,
            then,
        });
        cx.notify();
    }

    /// 下载更新前：游戏在跑就确认关闭，否则直接下载。
    pub(crate) fn ask_game_for_update(
        &mut self,
        version: String,
        then: Action,
        cx: &mut Context<Self>,
    ) {
        self.refresh_game_running();
        if !self.game_running {
            then(self, cx);
            return;
        }
        self.game_ask = Some(GameAsk {
            version,
            closing: false,
            then,
        });
        cx.notify();
    }

    // ---------------------------------------------------------------- 行为

    /// 收进托盘：进程不退，后台检查继续；首次隐藏发一条气泡说明。
    pub(crate) fn hide_to_tray(&mut self, cx: &mut Context<Self>) {
        self.quit_open = false;
        self.service.suspend_mods_watch();
        if !self.tray_hint_shown {
            self.tray_hint_shown = true;
            trovepal_core::tray::notify(
                &i18n::t("tray.hintTitle"),
                &i18n::t("tray.hintBody"),
            );
        }
        trovepal_core::tray::hide_main_window();
        // 对齐 mygo OnHide：托盘期间修剪工作集（TrimWorkingSetSoon）
        trovepal_core::native::trim_working_sets_soon();
        cx.notify();
    }

    /// 完全退出：先撤托盘图标、停监听，再让 GPUI 退出。
    pub(crate) fn quit_app(&mut self, cx: &mut Context<Self>) {
        self.service.stop_mods_watch();
        // 验证码反代：写 stop 让 helper 立即清理；helper 同时监听父进程退出兜底
        if self.captcha_ui.is_on() || self.captcha_residual {
            trovepal_core::captcha_proxy::request_stop();
        }
        trovepal_core::tray::shutdown();
        cx.quit();
    }

    pub(crate) fn push_toast(
        &mut self,
        text: impl Into<SharedString>,
        tone: Tone,
        cx: &mut Context<Self>,
    ) {
        let text: gpui_kit::SharedString = text.into();
        self.toast_log.push((tone, text.to_string(), trovepal_core::util::now_hms()));
        match tone {
            Tone::Danger => trovepal_core::diag::error("ui", text.as_ref()),
            Tone::Warn => trovepal_core::diag::warn("ui", text.as_ref()),
            _ => {}
        }
        if self.toast_log.len() > 100 {
            self.toast_log.remove(0);
        }
        let id = self.next_toast_id;
        self.next_toast_id = id.wrapping_add(1);
        self.toasts.push(Toast {
            id,
            text,
            tone,
            err: tone == Tone::Danger,
            at: Instant::now(),
        });
        // mygo 最多同时 6 条
        if self.toasts.len() > 6 {
            self.toasts.remove(0);
        }
        cx.notify();
    }

    /// 由 400ms 时钟调用：清掉过期 toast，返回是否有变化。
    pub(crate) fn expire_toasts(&mut self) -> bool {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.at.elapsed() < t.ttl());
        before != self.toasts.len()
    }

    /// 首启门里的「获取游戏目录」：读取**已启动的** Trove / Glyph 进程路径，
    /// 再向下解析到游戏目录（Glyph 启动器根 → `Games\Trove\<Live|PTS>`）。
    /// 不读取输入框——手填/浏览的路径走「使用此路径」。
    pub(crate) fn gate_detect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gate.busy {
            return;
        }
        self.gate.busy = true;
        self.gate.failed = false;
        self.gate.path_invalid = false;
        cx.notify();

        let mut sources: Vec<String> = Vec::new();
        // 游戏本体已启动：进程所在目录就是 Live/PTS
        if let Some(dir) = gamedir::running_game_dir() {
            sources.push(dir);
        }
        // Glyph 客户端已启动：从启动器根往下找游戏目录
        if let Some(dir) =
            trovepal_core::native::running_game_dir(&["GlyphClientApp.exe", "GlyphClient.exe"])
        {
            sources.push(dir.to_string_lossy().to_string());
        }
        // 兜底：Glyph 未启动时用注册表里的启动器安装根
        if let Some(exe) = gamedir::detect_glyph_launcher() {
            if let Some(root) = exe.parent() {
                sources.push(root.to_string_lossy().to_string());
            }
        }

        let mut resolved = false;
        for src in &sources {
            let Some((dir, variant)) = gamedir::resolve_game_dir_under(src) else {
                continue;
            };
            resolved = true;
            let target_id = if variant == "PTS" {
                "CustomPTS"
            } else {
                "CustomLive"
            };
            let _ = self.gate_apply_dir(dir, target_id, window, cx);
            break; // 解析出目录就认它，不再试后面的来源
        }
        if !resolved {
            self.gate.failed = true;
        }
        self.gate.busy = false;
        cx.notify();
    }

    /// 首启门里的「使用此路径」：解析输入框/浏览到的目录（Live 目录、安装根、
    /// Glyph 目录均可，自动向下查找）。
    pub(crate) fn gate_use_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.gate.open {
            return;
        }
        let raw = self.gate_path.read(cx).value().to_string();
        // 资源管理器「复制为路径」自带引号
        let raw = raw.trim().trim_matches('"').trim().to_string();
        self.gate.failed = false;
        self.gate.path_invalid = false;
        match gamedir::resolve_game_dir_under(&raw) {
            Some((dir, variant)) => {
                let target_id = if variant == "PTS" {
                    "CustomPTS"
                } else {
                    "CustomLive"
                };
                let _ = self.gate_apply_dir(dir, target_id, window, cx);
            }
            None => self.gate.path_invalid = true,
        }
        cx.notify();
    }

    /// 首启门里的「浏览…」：原生选择文件夹，选定后回填输入框。
    /// 文件夹对话框是模态阻塞调用，放后台任务跑。
    pub(crate) fn gate_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.gate.busy {
            return;
        }
        self.gate.busy = true;
        self.gate.failed = false;
        self.gate.path_invalid = false;
        cx.notify();
        let title = i18n::t("gatemodal.browseTitle");
        let owner = trovepal_core::tray::main_window_handle();
        let task = cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { trovepal_core::dialog::pick_folder(&title, owner) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.gate.busy = false;
                match res {
                    Ok(Some(dir)) => {
                        let state = this.gate_path.clone();
                        state.update(cx, |s, cx| s.set_value(&dir, window, cx));
                    }
                    Ok(None) => {} // 用户取消：不打扰
                    Err(e) => this.push_toast(e, Tone::Danger, cx),
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 门内确认一个游戏目录：写配置、切到该目标、刷新目标列表与设置页
    /// 输入框，成功后关门。目录若已被内置目标覆盖（如 Glyph Live），
    /// 直接落到那个目标，避免自定义项被 mod_targets 按目录去重掉。
    fn gate_apply_dir(
        &mut self,
        dir: String,
        target_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let covered = gamedir::detect_mod_targets()
            .into_iter()
            .find(|t| gamedir::same_path(&t.dir, &dir));
        let write_custom = covered.is_none();
        let target_id = covered
            .map(|t| t.id)
            .unwrap_or_else(|| target_id.to_string());
        let mut cfg = self.cfg.clone();
        if write_custom {
            if target_id == "CustomPTS" {
                cfg.custom_pts = dir.clone();
            } else {
                cfg.custom_live = dir.clone();
            }
        }
        // 门内的动作就是「用这个目录」：当前目标直接落过去，否则门关了但
        // 目标仍指向不存在的安装，界面继续无路径可用。
        cfg.active_target = target_id;
        match self.service.save_config(cfg) {
            Ok(_) => {
                self.reload_config();
                self.targets = self.service.mod_targets();
                // 设置页「安装」里的两个路径输入框同步，避免显示旧值
                let live = self.cfg.custom_live.clone();
                let pts = self.cfg.custom_pts.clone();
                let live_state = self.custom_live.clone();
                let pts_state = self.custom_pts.clone();
                live_state.update(cx, |s, cx| s.set_value(&live, window, cx));
                pts_state.update(cx, |s, cx| s.set_value(&pts, window, cx));
                let target = self.active_target();
                if let Err(e) = self.service.start_mods_watch(&target) {
                    trovepal_core::diag::error("watch", format!("start failed (gate): {e}"));
                }
                self.gate.open = false;
                self.push_toast(i18n::tf("toast.detectSaved", &[dir]), Tone::Success, cx);
                true
            }
            Err(e) => {
                self.push_toast(e, Tone::Danger, cx);
                false
            }
        }
    }

    // ---------------------------------------------------------------- 渲染

    #[allow(clippy::too_many_arguments)]
    fn dialog_buttons(
        &self,
        cx: &mut Context<Self>,
        secondary: (&'static str, String),
        primary: (&'static str, String),
        primary_danger: bool,
        primary_busy: bool,
        on_secondary: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        on_primary: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let (sid, slabel) = secondary;
        let (pid, plabel) = primary;
        let (s_on, p_on) = (std::rc::Rc::new(on_secondary), std::rc::Rc::new(on_primary));
        overlay::footer()
            .child({
                let s_on = std::rc::Rc::clone(&s_on);
                crate::widgets::button(sid)
                    .label(slabel)
                    .render(&p)
                    .on_click(cx.listener(move |this, _, _, cx| s_on(this, cx)))
            })
            .child({
                let mut b = crate::widgets::button(pid).label(plabel);
                b = if primary_danger {
                    b.kind(crate::widgets::BtnKind::Danger)
                } else {
                    b.primary()
                };
                if primary_busy {
                    b = b.busy(true).disabled(true);
                }
                b.render(&p)
                    .on_click(cx.listener(move |this, _, _, cx| p_on(this, cx)))
            })
            .into_any_element()
    }

    pub(crate) fn overlay_quit(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let panel = overlay::panel(&theme, 420.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::Close, Tone::Accent))
                    .child(overlay::title(&theme, i18n::t("quitmodal.title"))),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(i18n::t("quitmodal.lineA"))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme.foreground)
                            .child(i18n::t("quitmodal.bold")),
                    )
                    .child(i18n::t("quitmodal.lineB")),
            )
            .child(self.dialog_buttons(
                cx,
                ("quit-hide", i18n::t("quitmodal.hide")),
                ("quit-quit", i18n::t("quitmodal.quit")),
                false,
                false,
                |this, cx| this.hide_to_tray(cx),
                |this, cx| this.quit_app(cx),
            ));
        overlay::mount_closable("quit", &theme, panel, cx, |this, cx| {
            this.quit_open = false;
            cx.notify();
        })
    }

    pub(crate) fn overlay_game_ask(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(ask) = self.game_ask.as_ref() else {
            return div().into_any_element();
        };
        let closing = ask.closing;
        let line1 = i18n::tf("gamemodal.line1", std::slice::from_ref(&ask.version));
        let ok_label = if closing {
            i18n::t("gamemodal.closing")
        } else {
            i18n::t("gamemodal.closeAndContinue")
        };
        let panel = overlay::panel(&theme, 440.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::TriangleAlert, Tone::Warn))
                    .child(overlay::title(&theme, i18n::t("gamemodal.title"))),
            )
            .child(overlay::line(&theme, line1))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(i18n::t("gamemodal.line2a"))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(theme.warning)
                            .child(i18n::t("gamemodal.line2Bold")),
                    )
                    .child(i18n::t("gamemodal.line2b")),
            )
            .child(overlay::line(&theme, i18n::t("gamemodal.line3")))
            .child(self.dialog_buttons(
                cx,
                ("gma-cancel", i18n::t("common.cancel")),
                ("gma-ok", ok_label),
                false,
                closing,
                |this, cx| {
                    this.game_ask = None;
                    cx.notify();
                },
                |this, cx| this.confirm_close_game(cx),
            ));
        overlay::mount("game-ask", &theme, panel)
    }

    pub(crate) fn overlay_game_run(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(ask) = self.game_run.as_ref() else {
            return div().into_any_element();
        };
        let closing = ask.closing;
        let text = i18n::tf("gamerun.text", std::slice::from_ref(&ask.action));
        let ok_label = if closing {
            i18n::t("gamemodal.closing")
        } else {
            i18n::t("gamemodal.closeAndContinue")
        };
        let panel = overlay::panel(&theme, 440.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::TriangleAlert, Tone::Warn))
                    .child(overlay::title(&theme, i18n::t("gamerun.title"))),
            )
            .child(overlay::line(&theme, text))
            .child(self.dialog_buttons(
                cx,
                ("gmr-cancel", i18n::t("common.cancel")),
                ("gmr-ok", ok_label),
                false,
                closing,
                |this, cx| {
                    this.game_run = None;
                    cx.notify();
                },
                |this, cx| this.confirm_close_game(cx),
            ));
        overlay::mount_closable("game-run", &theme, panel, cx, |this, cx| {
            this.game_run = None;
            cx.notify();
        })
    }

    /// 更新器安装期等游戏关闭（对齐 mygo GameConfirmModal）：
    /// 取消 = 放弃本次更新；确认 = 关游戏后继续。
    pub(crate) fn overlay_game_wait(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(wait) = self.update_wait.as_ref() else {
            return div().into_any_element();
        };
        let closing = wait.closing;
        let line1 = i18n::tf("gamemodal.line1", std::slice::from_ref(&wait.version));
        let ok_label = if closing {
            i18n::t("gamemodal.closing")
        } else {
            i18n::t("gamemodal.closeAndContinue")
        };
        let panel = overlay::panel(&theme, 440.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::TriangleAlert, Tone::Warn))
                    .child(overlay::title(&theme, i18n::t("gamemodal.title"))),
            )
            .child(overlay::line(&theme, line1))
            .child(overlay::line(&theme, i18n::t("gamemodal.line3")))
            .child(self.dialog_buttons(
                cx,
                ("gw-cancel", i18n::t("common.cancel")),
                ("gw-ok", ok_label),
                false,
                closing,
                |this, cx| this.game_wait_cancel(cx),
                |this, cx| this.game_wait_confirm(cx),
            ));
        overlay::mount("game-wait", &theme, panel)
    }

    pub(crate) fn overlay_confirm(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(ask) = self.confirm.as_ref() else {
            return div().into_any_element();
        };
        let danger = ask.danger;
        let panel = overlay::panel(&theme, 440.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(
                        &theme,
                        IconName::TriangleAlert,
                        if danger { Tone::Danger } else { Tone::Info },
                    ))
                    .child(overlay::title(&theme, ask.title.clone())),
            )
            .child(overlay::line(&theme, ask.text.clone()))
            .child(self.dialog_buttons(
                cx,
                ("cfm-cancel", i18n::t("common.cancel")),
                ("cfm-ok", ask.ok.clone()),
                danger,
                false,
                |this, cx| {
                    this.confirm = None;
                    cx.notify();
                },
                |this, cx| {
                    if let Some(ask) = this.confirm.take() {
                        (ask.on_ok)(this, cx);
                    }
                    cx.notify();
                },
            ));
        overlay::mount_closable("confirm", &theme, panel, cx, |this, cx| {
            this.confirm = None;
            cx.notify();
        })
    }

    pub(crate) fn overlay_info(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(ask) = self.info_ask.as_ref() else {
            return div().into_any_element();
        };
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let panel = overlay::panel(&theme, 400.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::Info, Tone::Accent))
                    .child(overlay::title(&theme, ask.title.clone())),
            )
            .child(overlay::line(&theme, ask.text.clone()))
            .child(
                overlay::footer().child(
                    crate::widgets::button("info-ok")
                        .primary()
                        .label(ask.ok.clone())
                        .render(&p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.info_ask = None;
                            cx.notify();
                        })),
                ),
            );
        overlay::mount_closable("info-ask", &theme, panel, cx, |this, cx| {
            this.info_ask = None;
            cx.notify();
        })
    }

    pub(crate) fn overlay_update(&self, cx: &mut Context<Self>) -> AnyElement {
        use trovepal_core::changelog::{self, SectionKind};

        let theme = cx.theme().clone();
        let Some(ask) = self.update_ask.as_ref() else {
            return div().into_any_element();
        };
        let is_dark = theme.mode == gpui_kit::component::ThemeMode::Dark;
        let p = crate::theme::palette(crate::theme::active_skin(), is_dark);
        let version = ask.version.clone();
        let notes = ask.notes.clone();
        let forced = ask.forced;
        let installing = matches!(self.app_update_state, AppUpdateState::Installing);
        let doc = changelog::parse(&notes);

        let purple = if is_dark {
            gpui_kit::hsla(265. / 360., 0.72, 0.68, 1.0)
        } else {
            gpui_kit::hsla(265. / 360., 0.58, 0.45, 1.0)
        };

        let section_color = |kind: SectionKind| match kind {
            SectionKind::Feature => p.good,
            SectionKind::Fix => p.sky,
            SectionKind::Notice => purple,
            SectionKind::Compat => p.ink2,
            SectionKind::Other => p.ink3,
        };

        let mut panel = overlay::panel(&theme, 660.).child(
            h_flex()
                .gap_3()
                .items_center()
                .child(overlay::head(
                    &theme,
                    if forced {
                        IconName::TriangleAlert
                    } else {
                        IconName::ArrowDown
                    },
                    if forced { Tone::Danger } else { Tone::Accent },
                ))
                .child(overlay::title(
                    &theme,
                    if forced {
                        i18n::t("appupdate.forcedTitle")
                    } else {
                        i18n::tf("upmodal.title", std::slice::from_ref(&version))
                    },
                )),
        );

        if !doc.is_empty() {
            let mut content = v_flex().w_full().gap(px(14.));

            // 顶部导语段落
            if !doc.intro.is_empty() {
                let mut intro_box = v_flex().w_full().gap(px(6.));
                for para in &doc.intro {
                    intro_box = intro_box.child(
                        div()
                            .w_full()
                            .text_size(px(12.5))
                            .line_height(px(20.))
                            .text_color(p.ink2)
                            .child(para.clone()),
                    );
                }
                content = content.child(intro_box);
            }

            // 分类分组
            for section in &doc.sections {
                let accent = section_color(section.kind);
                let mut sec_col = v_flex().w_full().gap(px(8.));

                if !section.heading.is_empty() {
                    let count = section.items.len().to_string();
                    sec_col = sec_col.child(
                        h_flex().w_full().child(
                            h_flex()
                                .items_center()
                                .gap(px(6.))
                                .px(px(9.))
                                .py(px(3.))
                                .rounded_full()
                                .bg(accent.opacity(0.12))
                                .border_1()
                                .border_color(accent.opacity(0.28))
                                .child(
                                    div()
                                        .size(px(6.))
                                        .rounded_full()
                                        .bg(accent)
                                        .flex_none(),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(crate::widgets::W600)
                                        .text_color(accent)
                                        .child(section.heading.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(accent.opacity(0.8))
                                        .child(count),
                                ),
                        ),
                    );
                }

                if section.kind == SectionKind::Feature {
                    // 新功能：双列卡片网格
                    let mut grid = v_flex().w_full().gap(px(8.));
                    for chunk in section.items.chunks(2) {
                        let mut row = h_flex().w_full().items_stretch().gap(px(8.));
                        for item in chunk {
                            let mut card = v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(4.))
                                .p(px(12.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(p.line)
                                .bg(p.panel2);
                            if let Some(title) = item.title.as_deref() {
                                card = card.child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(crate::widgets::W600)
                                        .text_color(p.ink)
                                        .child(title.to_string()),
                                );
                            }
                            if !item.body.is_empty() {
                                card = card.child(
                                    div()
                                        .text_size(px(11.5))
                                        .line_height(px(18.5))
                                        .text_color(p.ink3)
                                        .child(item.body.clone()),
                                );
                            }
                            row = row.child(card);
                        }
                        if section.items.len() > 1 && chunk.len() == 1 {
                            row = row.child(div().flex_1().min_w_0());
                        }
                        grid = grid.child(row);
                    }
                    sec_col = sec_col.child(grid);
                } else {
                    // 修复 / 适配 / 升级提示 / 其他：圆点 + 行内加粗短标题 + 正文
                    let mut list = v_flex().w_full().gap(px(7.));
                    for item in &section.items {
                        let text_el: AnyElement = match item.title.as_deref() {
                            Some(title) if !item.body.is_empty() => {
                                let full = format!("{title} {}", item.body);
                                let style = gpui_kit::HighlightStyle {
                                    color: Some(p.ink),
                                    font_weight: Some(crate::widgets::W600),
                                    ..Default::default()
                                };
                                gpui_kit::StyledText::new(full)
                                    .with_highlights(vec![(0..title.len(), style)])
                                    .into_any_element()
                            }
                            Some(title) => div()
                                .font_weight(crate::widgets::W600)
                                .text_color(p.ink)
                                .child(title.to_string())
                                .into_any_element(),
                            None => div().child(item.body.clone()).into_any_element(),
                        };
                        list = list.child(
                            h_flex()
                                .w_full()
                                .items_start()
                                .gap(px(8.))
                                .pl(px(2.))
                                .child(
                                    div()
                                        .mt(px(7.))
                                        .size(px(5.))
                                        .rounded_full()
                                        .bg(accent)
                                        .flex_none(),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .line_height(px(19.))
                                        .text_color(p.ink2)
                                        .child(text_el),
                                ),
                        );
                    }
                    sec_col = sec_col.child(list);
                }

                content = content.child(sec_col);
            }

            let scroll = div()
                .id("update-notes-scroll")
                .w_full()
                .max_h(px(430.))
                .pr(px(12.))
                .overflow_y_scroll()
                .track_scroll(&self.update_notes_scroll)
                .child(content);

            panel = panel.child(
                div()
                    .relative()
                    .w_full()
                    .pt(px(2.))
                    .child(scroll)
                    .child(crate::pages::page_scrollbar(
                        &self.update_notes_scroll,
                        "update-notes-sb",
                    )),
            );
        }

        panel = panel
            .child(
                h_flex()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(IconName::Info).xsmall())
                    .child(if forced {
                        i18n::tf("appupdate.forcedText", std::slice::from_ref(&version))
                    } else {
                        i18n::t("upmodal.hintShort")
                    }),
            )
            .child(self.dialog_buttons(
                cx,
                (
                    "upd-later",
                    if forced {
                        i18n::t("appupdate.quit")
                    } else {
                        i18n::t("upmodal.later")
                    },
                ),
                ("upd-now", i18n::t("upmodal.now")),
                forced,
                installing,
                move |this, cx| {
                    // 强制模式的「退出应用」:干净退出(停监听/关托盘),否则保持原样
                    if forced {
                        this.service.stop_mods_watch();
                        trovepal_core::tray::shutdown();
                        cx.quit();
                        return;
                    }
                    this.update_ask = None;
                    cx.notify();
                },
                |this, cx| this.accept_app_update(cx),
            ));
        if forced {
            overlay::mount("update", &theme, panel)
        } else {
            overlay::mount_closable("update", &theme, panel, cx, |this, cx| {
                this.update_ask = None;
                cx.notify();
            })
        }
    }

    pub(crate) fn overlay_gate(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let failed = self.gate.failed;
        let path_invalid = self.gate.path_invalid;
        let busy = self.gate.busy;
        let step = |no: &str, title: String, desc: String| {
            h_flex()
                .gap_3()
                .items_start()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.muted)
                .child(
                    div()
                        .size(px(22.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(theme.primary)
                        .text_xs()
                        .text_color(theme.primary_foreground)
                        .child(no.to_string()),
                )
                .child(
                    v_flex()
                        .gap_0p5()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(desc),
                        ),
                )
        };

        let panel = overlay::panel(&theme, 500.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::Info, Tone::Accent))
                    .child(overlay::title(&theme, i18n::t("gatemodal.title"))),
            )
            .child(overlay::line(&theme, i18n::t("gatemodal.intro")))
            // ---------- 自动获取 ----------
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(i18n::t("gatemodal.autoTitle")),
            )
            .child(step(
                "1",
                i18n::t("gatemodal.step1"),
                i18n::t("gatemodal.step1Desc"),
            ))
            .child(step(
                "2",
                i18n::t("gatemodal.step2"),
                i18n::t("gatemodal.step2Desc"),
            ))
            .when(failed, |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .items_start()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        // 长中文没有空格,直接作为 flex 子项会按 min-content 撑出
                        // 面板右边界;必须包一层 flex_1 + min_w_0 才会换行。
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(i18n::t("gatemodal.missHint")),
                        ),
                )
            })
            .child(
                Button::new("gate-detect")
                    .primary()
                    .w_full()
                    .label(if busy {
                        i18n::t("gatemodal.detecting")
                    } else {
                        i18n::t("gatemodal.detect")
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.gate_detect(window, cx))),
            )
            // ---------- 分隔：或 ----------
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_center()
                    .child(div().flex_1().h(px(1.)).bg(theme.border))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(i18n::t("gatemodal.or")),
                    )
                    .child(div().flex_1().h(px(1.)).bg(theme.border)),
            )
            // ---------- 手动指定 ----------
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(i18n::t("gatemodal.manualTitle")),
            )
            .child(overlay::line(&theme, i18n::t("gatemodal.pathIntro")))
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::widgets::input_shell(
                                &p,
                                crate::widgets::input_focused(
                                    self.gate_path.clone(),
                                    cx,
                                    window,
                                ),
                                Input::new(&self.gate_path).focus_bordered(false),
                            )),
                    )
                    .child(
                        crate::widgets::button("gate-browse")
                            .small()
                            .icon("folder")
                            .label(i18n::t("gatemodal.browse"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.gate_browse(window, cx)
                            })),
                    ),
            )
            .when(path_invalid, |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .items_start()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(Icon::new(IconName::TriangleAlert).xsmall())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(i18n::t("gatemodal.pathInvalid")),
                        ),
                )
            })
            .child(
                crate::widgets::button("gate-use-path")
                    .label(i18n::t("gatemodal.pathUse"))
                    .disabled(busy || self.gate_path.read(cx).value().trim().is_empty())
                    .render(&p)
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.gate_use_path(window, cx)
                    })),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(
                        crate::widgets::button("gate-quit")
                            .small()
                            .danger()
                            .label(i18n::t("gatemodal.quit"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| this.quit_app(cx))),
                    ),
            );
        overlay::mount("gate", &theme, panel)
    }

    /// 首启探测到多个游戏目录时的选择弹窗（选择前不进入主界面操作）。
    pub(crate) fn overlay_choose_target(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let mut list = v_flex().w_full().gap_2();
        for t in &self.targets {
            let id = t.id.clone();
            let on = t.id == self.choose_sel;
            let label = gamedir::target_label_id(&t.id);
            let dir = t.dir.clone();
            let primary = theme.primary;
            let border = theme.border;
            let row = div()
                .id(SharedString::from(format!("choose-target-{}", t.id)))
                .w_full()
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded(px(8.))
                .border_1()
                .border_color(if on { primary } else { border })
                .bg(if on { theme.muted } else { theme.background })
                .cursor_pointer()
                .hover(move |s| s.border_color(primary))
                .child(
                    div()
                        .size(px(16.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(if on { primary } else { border })
                        .when(on, |el| {
                            el.child(div().size(px(8.)).rounded_full().bg(primary))
                        }),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .child(label),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(dir),
                        ),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.choose_sel = id.clone();
                    cx.notify();
                }));
            list = list.child(row);
        }
        let selected = !self.choose_sel.is_empty();
        let panel = overlay::panel(&theme, 560.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(overlay::head(&theme, IconName::Info, Tone::Accent))
                    .child(overlay::title(&theme, i18n::t("choosetarget.title"))),
            )
            .child(overlay::line(&theme, i18n::t("choosetarget.intro")))
            .child(list)
            .child(
                Button::new("choose-target-use")
                    .primary()
                    .w_full()
                    .label(i18n::t("choosetarget.use"))
                    .disabled(!selected)
                    .on_click(cx.listener(|this, _, _, cx| this.choose_target_apply(cx))),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(
                        crate::widgets::button("choose-target-quit")
                            .small()
                            .danger()
                            .label(i18n::t("gatemodal.quit"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| this.quit_app(cx))),
                    ),
            );
        overlay::mount("choose-target", &theme, panel)
    }

    /// 选择框确认：落盘目标并关门。
    pub(crate) fn choose_target_apply(&mut self, cx: &mut Context<Self>) {
        if self.choose_sel.is_empty() {
            return;
        }
        let label = gamedir::target_label_id(&self.choose_sel);
        let mut cfg = self.cfg.clone();
        cfg.active_target = self.choose_sel.clone();
        match self.service.save_config(cfg) {
            Ok(_) => {
                self.reload_config();
                self.targets = self.service.mod_targets();
                self.choose_open = false;
                self.push_toast(i18n::tf("main.targetSwitched", &[label]), Tone::Info, cx);
            }
            Err(e) => self.push_toast(e, Tone::Danger, cx),
        }
        cx.notify();
    }

    pub(crate) fn overlay_toasts(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            cx.theme().mode == gpui_kit::component::ThemeMode::Dark,
        );
        let motion = crate::theme::motion_enabled() && !cx.reduce_motion();
        let prism = p.is_prism();
        let now = Instant::now();
        let mut stack = v_flex().gap(px(6.)).items_end();
        for msg in &self.toasts {
            let id = msg.id;
            let color = msg.tone.toast_color(&p);
            let age = now.saturating_duration_since(msg.at);
            let ttl = msg.ttl();
            // 离场：最后 160ms 右移 28px 淡出；进场：320ms 右滑 24px 淡入
            let left_in = ttl.saturating_sub(age);
            let fade = if !motion {
                1.
            } else if left_in < TOAST_EXIT {
                left_in.div_duration_f32(TOAST_EXIT)
            } else if age < TOAST_ENTER {
                age.div_duration_f32(TOAST_ENTER)
            } else {
                1.0
            };
            // 位移：进场从右侧 24px 滑入；离场向右 28px 滑出（无 transform，用负右缘+裁切）
            let shift = if left_in < TOAST_EXIT {
                28. * (1. - fade)
            } else if age < TOAST_ENTER {
                24. * (1. - fade)
            } else {
                0.
            };

            let mut body = h_flex()
                .id(("toast", id))
                .gap_2()
                .items_center()
                .max_w(px(420.))
                .opacity(fade)
                .mr(px(-shift));
            if prism {
                // 贴纸风：圆角 12、2px 描边（err=珊瑚/warn=日/其余 ToastLine）、硬阴影、前导色块
                body = body
                    .px(px(10.))
                    .py(px(9.))
                    .pl(px(12.))
                    .rounded(px(12.))
                    .border_2()
                    .border_color(match msg.tone {
                        Tone::Danger => p.coral,
                        Tone::Warn => p.sun,
                        _ => p.toast_line,
                    })
                    .bg(p.toast_bg)
                    .shadow(crate::widgets::hard_shadow(&p, 4.))
                    .child(
                        div()
                            .size(px(10.))
                            .rounded(px(3.))
                            .bg(color)
                            .flex_none(),
                    );
            } else {
                // 默认风格：圆角 6、1px ToastLine、左侧 3px 类型色条 + 类型图标
                body = body
                    .pl(px(13.))
                    .pr(px(10.))
                    .py_2()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.toast_line)
                    .bg(p.toast_bg)
                    .shadow(vec![gpui_kit::BoxShadow {
                        color: p.shadow,
                        offset: gpui_kit::point(px(0.), px(16.)),
                        blur_radius: px(36.),
                        spread_radius: px(-22.),
                        inset: false,
                    }])
                    .child(
                        div()
                            .w(px(3.))
                            .self_stretch()
                            .rounded(px(1.5))
                            .bg(color)
                            .flex_none(),
                    )
                    .child(
                        crate::widgets::icon(
                            match msg.tone {
                                Tone::Danger => "alert",
                                Tone::Warn => "warn",
                                Tone::Success => "checkCircle",
                                _ => "infoCircle",
                            },
                            true,
                            15.,
                        )
                        .text_color(color)
                        .flex_none(),
                    );
            }
            body = body.child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.ink)
                    .min_w_0()
                    .child(msg.text.clone()),
            );
            // 关闭钮 22×22（mygo toastView）
            body = body.child(
                div()
                    .id(("toast-close", id))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_color(p.ink3)
                    .hover(move |s| s.bg(p.hover).text_color(p.ink))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(idx) = this.toasts.iter().position(|t| t.id == id) {
                            this.toasts.remove(idx);
                            cx.notify();
                        }
                    }))
                    .child(crate::widgets::icon("close", !prism, 12.).text_color(p.ink3))
                    .flex_none(),
            );
            // 计时条：底部色，3.6s 线性收缩（web 同为固定 3.6s，与 error 6s ttl 的错位也原样复刻）
            // refined = 语义色 35%（ok 绿/error 红，其余 brand-soft）；prism = 纯 brand 实色 + 白圈
            let bar_h = if prism { 4. } else { 2. };
            let bar_color = if prism {
                p.accent
            } else {
                match msg.tone {
                    Tone::Success => p.good.opacity(0.35),
                    Tone::Danger => p.bad.opacity(0.35),
                    _ => p.accent.opacity(0.13),
                }
            };
            let mut timer = div().h_full().bg(bar_color);
            if prism {
                timer = timer.rounded(px(2.)).shadow(vec![gpui_kit::BoxShadow {
                    color: p.ink.opacity(0.16),
                    offset: gpui_kit::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(1.),
                    inset: false,
                }]);
            }
            let timer = if motion {
                timer
                    .with_animation("toast-timer", msg.animation(age), move |el, v| {
                        let remaining = 1. - v * ttl.div_duration_f32(TOAST_TIMER);
                        el.w(gpui_kit::relative(remaining.max(0.)))
                    })
                    .into_any_element()
            } else {
                timer.w_full().into_any_element()
            };
            body = body.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(bar_h))
                    .overflow_hidden()
                    .child(timer),
            );
            let body = div().relative().child(body);
            stack = stack.child(body);
        }
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .items_end()
            .pr(px(14.))
            .pb(px(if prism { 44. } else { 40. }))
            .overflow_hidden()
            .child(stack)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toast(err: bool) -> Toast {
        Toast {
            id: 0,
            text: "test".into(),
            tone: if err { Tone::Danger } else { Tone::Success },
            err,
            at: Instant::now(),
        }
    }

    #[test]
    fn only_the_countdown_limits_normal_toast_refreshes() {
        let msg = toast(false);
        assert_eq!(msg.animation(Duration::ZERO).duration, TOAST_TTL);
        assert_eq!(msg.animation(Duration::ZERO).max_fps, None);
        assert_eq!(msg.animation(TOAST_ENTER).max_fps, Some(60.));
        assert_eq!(msg.animation(TOAST_TTL - TOAST_EXIT).max_fps, None);
    }

    #[test]
    fn error_toast_wakes_for_exit_after_countdown_ends() {
        let msg = toast(true);
        let exit = TOAST_TTL_ERR - TOAST_EXIT;
        for age in [TOAST_TIMER, Duration::from_secs(5)] {
            let animation = msg.animation(age);
            assert_eq!(animation.duration, TOAST_TTL_ERR);
            let delay = 1. / animation.max_fps.unwrap();
            assert!((delay - (exit - age).as_secs_f32()).abs() < 0.0001);
        }
        assert_eq!(msg.animation(exit).max_fps, None);
        assert_eq!(msg.animation(TOAST_TTL_ERR).max_fps, None);
    }
}
