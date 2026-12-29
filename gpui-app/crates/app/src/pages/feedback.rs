//! 问题反馈页：浏览器 PKCE 账号授权登录、原生提交/查看/追评反馈、本地脱敏诊断报告预览与离线导出。
//!
//! 约束：
//! - 桌面端不收网站密码、不读浏览器 Cookie；受限令牌仅允许反馈读写，经 Windows DPAPI 加密持久化。
//! - 退出登录或换号时立即清空内存中的工单列表、详情、草稿、已选截图与脱敏快照，并递增请求代际丢弃旧账号迟到响应。
//! - 离线时仍可预览与导出本地脱敏诊断报告；同时保留「在浏览器打开」作为兜底。

use std::path::PathBuf;

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Div, Entity, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    Window, div, px,
};
use trovepal_core::desktop_auth::{self, DesktopAuthSession, PkceLoginFlow};
use trovepal_core::feedback::{
    self, DiagnosticSnapshot, DiagnosticSummary, MAX_REPORT_BYTES,
};
use trovepal_core::feedback_api::{
    self, CreateFeedbackInput, DesktopClientMeta, FeedbackDetail, FeedbackListItem,
};
use trovepal_core::{dialog, endpoints, i18n, nav::DesktopAuthCallback};

use crate::overlay::Tone;
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind};

const CATEGORIES: [(&str, &str); 5] = [
    ("bug", "feedback.cat.bug"),
    ("feature", "feedback.cat.feature"),
    ("translation", "feedback.cat.translation"),
    ("mod", "feedback.cat.mod"),
    ("other", "feedback.cat.other"),
];

const STATUS_FILTERS: [(&str, &str); 5] = [
    ("", "feedback.status.all"),
    ("open", "feedback.status.open"),
    ("in_progress", "feedback.status.in_progress"),
    ("resolved", "feedback.status.resolved"),
    ("closed", "feedback.status.closed"),
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum FeedbackTab {
    #[default]
    Submit,
    Mine,
    Diag,
}

/// 反馈页运行时状态（仅存内存；令牌本体经 DPAPI 加密持久化，退出时清理）。
pub(crate) struct FeedbackUiState {
    pub tab: FeedbackTab,
    pub session: Option<DesktopAuthSession>,
    avatar: Option<std::sync::Arc<gpui_kit::gpui::RenderImage>>,
    pub pending_login: Option<PkceLoginFlow>,
    pub auth_busy: bool,
    /// 账号隔离代际号：登出/换号时递增，丢弃旧账号在途异步响应
    pub account_gen: u64,
    detail_gen: u64,

    // 手动粘贴授权码兜底
    pub manual_code_input: Entity<InputState>,

    // 原生提交表单
    pub category: String,
    pub title_input: Entity<InputState>,
    pub content_input: Entity<TextareaState>,
    pub contact_input: Entity<InputState>,
    pub attach_diag: bool,
    pub selected_images: Vec<PathBuf>,
    pub client_request_id: String,
    pub submit_busy: bool,

    // 我的反馈列表与详情
    pub status_filter: String,
    pub list_items: Vec<FeedbackListItem>,
    pub list_total: i32,
    pub list_page: i32,
    pub list_loading: bool,
    pub detail: Option<FeedbackDetail>,
    pub detail_loading: bool,
    pub reply_input: Entity<TextareaState>,
    pub client_reply_id: String,
    pub reply_busy: bool,
    pub selected_id: Option<i64>,
    pub email_notify_busy: bool,
    pub email_notify_synced: bool,
    pub list_scroll: ScrollHandle,
    pub thread_scroll: ScrollHandle,
    pub form_scroll: ScrollHandle,
    pub diag_scroll: ScrollHandle,

    // 本地诊断报告（离线可用）
    pub include_logs: bool,
    pub diag_busy: bool,
    pub snapshot: Option<DiagnosticSnapshot>,
    pub snapshot_expanded: bool,
    pub last_exported: Option<String>,
    pub fallback_url: Option<String>,
}

impl FeedbackUiState {
    pub(crate) fn new(backend_url: &str, window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let session = if endpoints::is_configured(backend_url) {
            desktop_auth::load_saved_session()
        } else {
            None
        };
        Self::for_session(session, 1, window, cx)
    }

    fn for_session(
        session: Option<DesktopAuthSession>,
        account_gen: u64,
        window: &mut Window,
        cx: &mut Context<AppShell>,
    ) -> Self {
        let manual_code_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("feedback.auth.manualCodePh"))
        });
        let title_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("feedback.form.titlePh"))
        });
        let content_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(i18n::t("feedback.form.contentPh"))
                .rows(5)
        });
        let contact_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder(i18n::t("feedback.form.contactPh"));
            if let Some(email) = session.as_ref().and_then(|s| s.email.as_deref()) {
                if !email.trim().is_empty() {
                    st.set_value(email.trim().to_string(), window, cx);
                }
            }
            st
        });
        let reply_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(i18n::t("feedback.mine.replyPh"))
                .rows(3)
        });

        Self {
            tab: FeedbackTab::Submit,
            session,
            avatar: None,
            pending_login: None,
            auth_busy: false,
            account_gen,
            detail_gen: 0,
            manual_code_input,
            category: "bug".to_string(),
            title_input,
            content_input,
            contact_input,
            attach_diag: true,
            selected_images: Vec::new(),
            client_request_id: feedback_api::new_uuid_v4(),
            submit_busy: false,
            status_filter: String::new(),
            list_items: Vec::new(),
            list_total: 0,
            list_page: 1,
            list_loading: false,
            detail: None,
            detail_loading: false,
            reply_input,
            client_reply_id: feedback_api::new_uuid_v4(),
            reply_busy: false,
            selected_id: None,
            email_notify_busy: false,
            email_notify_synced: false,
            list_scroll: ScrollHandle::new(),
            thread_scroll: ScrollHandle::new(),
            form_scroll: ScrollHandle::new(),
            diag_scroll: ScrollHandle::new(),
            include_logs: false,
            diag_busy: false,
            snapshot: None,
            snapshot_expanded: false,
            last_exported: None,
            fallback_url: None,
        }
    }
}

impl AppShell {
    /// 侧栏顶部账号登录栏：未登录显示账号图标与「账号登录」，已登录显示账号头像、用户名与退出按钮。
    pub(crate) fn sidebar_account_bar(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let hover_bg = p.hover;
        let avatar_box = |active: bool, online: bool| {
            let el = div()
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(28.))
                .rounded_full()
                .bg(p.bg2)
                .border_1()
                .border_color(if active { p.accent } else { p.line });
            let content = match self.feedback.avatar.as_ref().filter(|_| online) {
                Some(image) => gpui_kit::img(image.clone())
                    .size_full()
                    .rounded_full()
                    .into_any_element(),
                None => widgets::icon("user", true, 15.)
                    .text_color(if online || active { p.accent_text } else { p.ink2 })
                    .into_any_element(),
            };
            el.child(content).when(online, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .right_0()
                        .size(px(8.))
                        .rounded_full()
                        .bg(p.mint)
                        .border_1()
                        .border_color(p.side_bg),
                )
            })
        };

        if let Some(sess) = &self.feedback.session {
            h_flex()
                .id("sidebar-account-logged-in")
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .px_1()
                .py(px(4.))
                .rounded(px(8.))
                .child(
                    h_flex()
                        .id("sidebar-account-open-fb")
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(9.))
                        .px_1()
                        .py(px(2.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.switch_page(crate::shell::Page::Feedback, cx);
                        }))
                        .child(avatar_box(false, true))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(13.5))
                                        .font_weight(widgets::W650)
                                        .text_color(p.ink)
                                        .child(sess.username.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(p.ink3)
                                        .mt(px(2.))
                                        .whitespace_nowrap()
                                        .child(i18n::t("feedback.auth.sidebarLoggedIn")),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("sidebar-account-logout")
                        .flex_none()
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(p.ink3)
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.logout_desktop_account(window, cx);
                        }))
                        .child(i18n::t("feedback.auth.logoutBtn")),
                )
        } else {
            let waiting = self.feedback.pending_login.is_some();
            h_flex()
                .id("sidebar-account-login")
                .w_full()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .px_1()
                .py(px(4.))
                .rounded(px(8.))
                .child(
                    h_flex()
                        .id("sidebar-account-login-trigger")
                        .flex_1()
                        .min_w_0()
                        .items_center()
                        .gap(px(9.))
                        .px_1()
                        .py(px(2.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.switch_page(crate::shell::Page::Feedback, cx);
                            if this.feedback.pending_login.is_none() {
                                this.start_desktop_browser_login(cx);
                            }
                        }))
                        .child(avatar_box(waiting, false))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(widgets::W650)
                                        .text_color(if waiting { p.accent_text } else { p.ink })
                                        .whitespace_nowrap()
                                        .child(i18n::t("feedback.auth.sidebarTitle")),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_size(px(11.))
                                        .text_color(if waiting { p.accent_text } else { p.ink3 })
                                        .mt(px(2.))
                                        .whitespace_nowrap()
                                        .child(if waiting {
                                            i18n::t("feedback.auth.sidebarWaiting")
                                        } else {
                                            i18n::t("feedback.auth.sidebarHint")
                                        }),
                                ),
                        ),
                )
                .child(if waiting {
                    div()
                        .id("sidebar-account-cancel-login")
                        .flex_none()
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(p.ink3)
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_desktop_browser_login(cx);
                        }))
                        .child(i18n::t("feedback.auth.cancelLogin"))
                } else {
                    div()
                        .id("sidebar-account-login-arrow")
                        .flex_none()
                        .px_1()
                        .text_size(px(12.))
                        .text_color(p.ink3)
                        .child("→")
                })
        }
    }

    pub(crate) fn page_feedback(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if self.feedback.session.is_some() && !self.feedback.email_notify_synced {
            let entity = cx.entity().clone();
            window.defer(cx, move |window, cx| {
                entity.update(cx, |this, cx| {
                    this.sync_email_notify_bg(window, cx);
                });
            });
        }
        let p = self.palette();
        let is_logged_in = self.feedback.session.is_some();
        let active_tab = self.feedback.tab;
        let effective_url = self.feedback_backend_url();
        let submit_url = feedback::feedback_submit_url(&effective_url);
        let tab_btn = |id: &'static str, label: String, active: bool| {
            let hover_bg = p.hover;
            div()
                .id(id)
                .px(px(12.))
                .py(px(6.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(if active { widgets::W650 } else { widgets::W550 })
                .text_color(if active { p.ink } else { p.ink2 })
                .when(active, |d| {
                    d.bg(p.panel).border_1().border_color(p.line)
                })
                .when(!active, |d| d.hover(move |s| s.bg(hover_bg).text_color(p.ink)))
                .child(label)
        };

        let mut tab_items = h_flex()
            .items_center()
            .gap(px(2.))
            .p(px(3.))
            .rounded(px(8.))
            .bg(p.bg2)
            .border_1()
            .border_color(p.line);

        if is_logged_in {
            let mine_label = if self.feedback.list_total > 0 {
                format!("{} ({})", i18n::t("feedback.tab.mine"), self.feedback.list_total)
            } else {
                i18n::t("feedback.tab.mine")
            };
            tab_items = tab_items
                .child(
                    tab_btn(
                        "fb-tab-submit",
                        i18n::t("feedback.tab.submit"),
                        active_tab == FeedbackTab::Submit,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.feedback.tab = FeedbackTab::Submit;
                        cx.notify();
                    })),
                )
                .child(
                    tab_btn(
                        "fb-tab-mine",
                        mine_label,
                        active_tab == FeedbackTab::Mine,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.feedback.tab = FeedbackTab::Mine;
                        if this.feedback.list_items.is_empty() && !this.feedback.list_loading {
                            this.load_my_feedback_list_bg(window, cx);
                        }
                        cx.notify();
                    })),
                );
        } else {
            tab_items = tab_items.child(
                tab_btn(
                    "fb-tab-auth",
                    i18n::t("feedback.auth.sidebarTitle"),
                    active_tab != FeedbackTab::Diag,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.feedback.tab = FeedbackTab::Submit;
                    cx.notify();
                })),
            );
        }

        tab_items = tab_items.child(
            tab_btn(
                "fb-tab-diag",
                "诊断报告".to_string(),
                active_tab == FeedbackTab::Diag,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.feedback.tab = FeedbackTab::Diag;
                cx.notify();
            })),
        );

        let top_bar = h_flex()
            .flex_none()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .flex_wrap()
            .child(tab_items)
            .child(
                widgets::button("fb-header-open-web")
                    .kind(BtnKind::Quiet)
                    .icon("external")
                    .label(i18n::t("feedback.openWeb"))
                    .render(&p)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let target = submit_url.clone();
                        if let Err(e) = this.service.open_external(&target) {
                            this.feedback.fallback_url = Some(target);
                            this.push_toast(i18n::tf("feedback.openFailed", &[e]), Tone::Warn, cx);
                        }
                        cx.notify();
                    })),
            );

        let workspace = match (is_logged_in, active_tab) {
            (_, FeedbackTab::Diag) => self.feedback_diag_view(&p, cx).into_any_element(),
            (false, _) => self.feedback_auth_view(&p, cx).into_any_element(),
            (true, FeedbackTab::Submit) => self.feedback_submit_view(&p, cx).into_any_element(),
            (true, FeedbackTab::Mine) => self.feedback_mine_split_view(&p, cx).into_any_element(),
        };

        v_flex()
            .size_full()
            .overflow_hidden()
            .px(px(26.))
            .pt(px(18.))
            .pb(px(18.))
            .gap(px(12.))
            .child(
                v_flex()
                    .flex_none()
                    .gap(px(8.))
                    .child(crate::pages::page_header(
                        &p,
                        i18n::t("feedback.title"),
                        i18n::t("feedback.subtitle"),
                        "about",
                    ))
                    .child(div().child(self.notice(cx)))
                    .child(top_bar),
            )
            .child(
                crate::shared_ui::panel(&p, 12., 4.)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(workspace),
            )
    }

    fn feedback_backend_url(&self) -> String {
        desktop_auth::effective_backend_url(&self.cfg.backend_url)
    }

    fn feedback_auth_view(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .child(
                self.feedback_auth_card(p, cx)
                    .w_full()
                    .max_w(px(560.)),
            )
    }

    fn feedback_submit_view(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let current_cat = self.feedback.category.as_str();
        let attach_diag = self.feedback.attach_diag;
        let submit_busy = self.feedback.submit_busy;
        let hover_bg = p.hover;
        let summary = self.collect_feedback_summary();

        let field_label = |text: &str| {
            div()
                .text_size(px(11.5))
                .font_weight(widgets::W600)
                .text_color(p.ink2)
                .child(text.to_string())
        };

        let mut cat_row = h_flex().gap(px(6.)).flex_wrap();
        for (idx, (cat_id, label_key)) in CATEGORIES.iter().copied().enumerate() {
            let selected = current_cat == cat_id;
            cat_row = cat_row.child(
                div()
                    .id(("fb-cat", idx))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded_full()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .font_weight(if selected { widgets::W650 } else { widgets::W550 })
                    .border_1()
                    .border_color(if selected { p.accent } else { p.line })
                    .bg(if selected { p.accent_soft } else { p.bg2 })
                    .text_color(if selected { p.accent_text } else { p.ink2 })
                    .when(!selected, |d| d.hover(move |s| s.bg(hover_bg).text_color(p.ink)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.feedback.category = cat_id.to_string();
                        this.feedback.client_request_id = feedback_api::new_uuid_v4();
                        cx.notify();
                    }))
                    .child(i18n::t(label_key)),
            );
        }

        let mut img_chips = h_flex().gap(px(6.)).flex_wrap().items_center().child(
            widgets::button("fb-pick-image")
                .kind(BtnKind::Quiet)
                .icon("image")
                .label(format!(
                    "{} ({}/3)",
                    i18n::t("feedback.form.addImage"),
                    self.feedback.selected_images.len()
                ))
                .render(p)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.feedback.selected_images.len() >= 3 {
                        return;
                    }
                    this.pick_feedback_image_bg(cx);
                })),
        );

        for (idx, path) in self.feedback.selected_images.iter().enumerate() {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_string();
            img_chips = img_chips.child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .pl(px(8.))
                    .pr(px(4.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .bg(p.bg2)
                    .border_1()
                    .border_color(p.line)
                    .child(div().text_size(px(11.5)).text_color(p.ink2).child(name))
                    .child(
                        div()
                            .id(("fb-rm-img", idx))
                            .px(px(4.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(p.ink3)
                            .hover(move |s| s.bg(hover_bg).text_color(p.ink))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if idx < this.feedback.selected_images.len() {
                                    this.feedback.selected_images.remove(idx);
                                    this.feedback.client_request_id = feedback_api::new_uuid_v4();
                                    cx.notify();
                                }
                            }))
                            .child("×"),
                    ),
            );
        }

        let attach_diag_row = h_flex()
            .id("fb-toggle-attach-diag")
            .items_center()
            .gap(px(7.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.feedback.attach_diag = !this.feedback.attach_diag;
                this.feedback.client_request_id = feedback_api::new_uuid_v4();
                cx.notify();
            }))
            .child(
                div()
                    .size(px(15.))
                    .flex_none()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if attach_diag { p.accent } else { p.line2 })
                    .when(attach_diag, |el| el.bg(p.accent))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(10.5))
                    .text_color(p.accent_ink)
                    .child(if attach_diag { "✓" } else { "" }),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(p.ink2)
                    .child(format!(
                        "{} (v{} · {} · {} 个模组)",
                        i18n::t("feedback.form.attachDiag"),
                        summary.app_version(),
                        summary.os_info(),
                        summary.enabled_mod_count()
                    )),
            );

        let email_info = self.feedback.session.as_ref().map(|s| {
            (
                s.email.clone().unwrap_or_default(),
                s.email_confirmed,
                s.feedback_email_notify,
            )
        });
        let email_notify_busy = self.feedback.email_notify_busy;
        let email_notify_row = if let Some((email, confirmed, enabled)) = email_info {
            if !email.trim().is_empty() {
                let checked = confirmed && enabled;
                Some(
                    h_flex()
                        .id("fb-toggle-email-notify")
                        .items_center()
                        .gap(px(6.))
                        .pt(px(2.))
                        .when(confirmed && !email_notify_busy, |d| d.cursor_pointer())
                        .when(!confirmed, |d| d.opacity(0.6))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !confirmed || this.feedback.email_notify_busy {
                                return;
                            }
                            this.toggle_email_notify_bg(!enabled, window, cx);
                        }))
                        .child(
                            div()
                                .size(px(14.))
                                .flex_none()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(if checked { p.accent } else { p.line2 })
                                .when(checked, |el| el.bg(p.accent))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.))
                                .text_color(p.accent_ink)
                                .child(if checked { "✓" } else { "" }),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink2)
                                .child(if confirmed {
                                    "有动态时邮件通知"
                                } else {
                                    "邮箱未验证，验证后可邮件通知"
                                }),
                        ),
                )
            } else {
                None
            }
        } else {
            None
        };

        let form_body = v_flex()
            .gap(px(12.))
            .child(v_flex().gap(px(6.)).child(field_label("问题分类")).child(cat_row))
            .child(
                h_flex()
                    .gap(px(12.))
                    .items_start()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(5.))
                            .child(field_label("标题"))
                            .child(
                                div()
                                    .rounded(px(6.))
                                    .bg(p.input)
                                    .border_1()
                                    .border_color(p.line)
                                    .overflow_hidden()
                                    .child(
                                        Input::new(&self.feedback.title_input)
                                            .bordered(false)
                                            .focus_bordered(false),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .w(px(260.))
                            .flex_none()
                            .gap(px(5.))
                            .child(field_label("联系方式（可选）"))
                            .child(
                                div()
                                    .rounded(px(6.))
                                    .bg(p.input)
                                    .border_1()
                                    .border_color(p.line)
                                    .overflow_hidden()
                                    .child(
                                        Input::new(&self.feedback.contact_input)
                                            .bordered(false)
                                            .focus_bordered(false),
                                    ),
                            )
                            .when_some(email_notify_row, |col, el| col.child(el)),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h(px(160.))
                    .gap(px(5.))
                    .child(field_label("详细描述"))
                    .child(
                        div()
                            .flex_1()
                            .rounded(px(6.))
                            .bg(p.input)
                            .border_1()
                            .border_color(p.line)
                            .overflow_hidden()
                            .child(Textarea::new(&self.feedback.content_input).bordered(false)),
                    ),
            )
            .child(img_chips);

        let footer = h_flex()
            .flex_none()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .flex_wrap()
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(p.line)
            .bg(p.bg2)
            .child(attach_diag_row)
            .child(
                widgets::button("fb-native-submit")
                    .label(if submit_busy {
                        i18n::t("feedback.form.submitting")
                    } else {
                        i18n::t("feedback.form.submit")
                    })
                    .render(p)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_native_feedback_bg(window, cx);
                    })),
            );

        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("fb-form-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.feedback.form_scroll)
                            .p(px(20.))
                            .child(form_body),
                    )
                    .child(crate::pages::page_scrollbar(&self.feedback.form_scroll, "fb-form-sb")),
            )
            .child(footer)
    }

    fn feedback_diag_view(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .id("fb-diag-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.feedback.diag_scroll)
                    .p(px(20.))
                    .child(self.feedback_diag_card(p, cx).w_full()),
            )
            .child(crate::pages::page_scrollbar(&self.feedback.diag_scroll, "fb-diag-sb"))
    }

    /// 「我的反馈」桌面端主从双栏视图：左列表固定宽度独立滚动，右详情与聊天区占满剩余宽度，回复框固定在底部。
    fn feedback_mine_split_view(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(self.feedback_mine_queue_pane(p, cx))
            .child(self.feedback_mine_detail_pane(p, cx))
    }

    /// 账号授权卡：支持浏览器 PKCE 登录、手动粘贴授权码兜底与浏览器兜底入口。
    fn feedback_auth_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let effective_url = self.feedback_backend_url();
        let submit_url = feedback::feedback_submit_url(&effective_url);
        let history_url = feedback::feedback_history_url(&effective_url);
        let submit_for_open = submit_url.clone();
        let history_for_open = history_url.clone();

        // 账号授权视图内部不再套外层 panel，直接放在 workspace 容器中
        let mut card = v_flex().gap(px(12.));

        if let Some(sess) = &self.feedback.session {
            card = card
                .child(
                    h_flex()
                        .justify_between()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(widgets::W650)
                                .text_color(p.ink)
                                .child(i18n::tf(
                                    "feedback.auth.loggedInAs",
                                    std::slice::from_ref(&sess.username),
                                )),
                        )
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .flex_wrap()
                                .child(
                                    widgets::button("fb-open-web-fallback")
                                        .kind(BtnKind::Quiet)
                                        .icon("globe")
                                        .label(i18n::t("feedback.openWeb"))
                                        .render(p)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let target = submit_for_open.clone();
                                            if let Err(e) = this.service.open_external(&target) {
                                                this.feedback.fallback_url = Some(target);
                                                this.push_toast(
                                                    i18n::tf("feedback.openFailed", &[e]),
                                                    Tone::Warn,
                                                    cx,
                                                );
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    widgets::button("fb-logout")
                                        .kind(BtnKind::Quiet)
                                        .label(i18n::t("feedback.auth.logoutBtn"))
                                        .render(p)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.logout_desktop_account(window, cx);
                                        })),
                                ),
                        ),
                );
        } else {
            let pending = self.feedback.pending_login.as_ref();
            let auth_busy = self.feedback.auth_busy;

            card = card
                .child(
                    div()
                        .text_size(px(14.5))
                        .font_weight(widgets::W650)
                        .text_color(p.ink)
                        .child(i18n::t("feedback.auth.loggedOutTitle")),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink2)
                        .child(i18n::t("feedback.auth.loggedOutDesc")),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(
                            widgets::button("fb-start-login")
                                .icon("globe")
                                .label(i18n::t("feedback.auth.loginBtn"))
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_desktop_browser_login(cx);
                                })),
                        )
                        .child(
                            widgets::button("fb-open-web-guest")
                                .kind(BtnKind::Quiet)
                                .label(i18n::t("feedback.openWeb"))
                                .render(p)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let target = submit_for_open.clone();
                                    if let Err(e) = this.service.open_external(&target) {
                                        this.feedback.fallback_url = Some(target);
                                        this.push_toast(
                                            i18n::tf("feedback.openFailed", &[e]),
                                            Tone::Warn,
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            widgets::button("fb-open-history-guest")
                                .kind(BtnKind::Quiet)
                                .label(i18n::t("feedback.openHistory"))
                                .render(p)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let target = history_for_open.clone();
                                    if let Err(e) = this.service.open_external(&target) {
                                        this.feedback.fallback_url = Some(target);
                                        this.push_toast(
                                            i18n::tf("feedback.openFailed", &[e]),
                                            Tone::Warn,
                                            cx,
                                        );
                                    }
                                    cx.notify();
                                })),
                        ),
                );

            if let Some(flow) = pending {
                let auth_url_copy = flow.authorize_url().to_string();
                card = card
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink2)
                            .child(i18n::t("feedback.auth.waiting")),
                    )
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(10.))
                                    .py(px(6.))
                                    .rounded(px(6.))
                                    .bg(p.bg2)
                                    .border_1()
                                    .border_color(p.line)
                                    .child(
                                        Input::new(&self.feedback.manual_code_input)
                                            .focus_bordered(false),
                                    ),
                            )
                            .child(
                                widgets::button("fb-submit-manual-code")
                                    .label(if auth_busy {
                                        i18n::t("common.loading")
                                    } else {
                                        i18n::t("feedback.auth.submitCode")
                                    })
                                    .render(p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let code = this
                                            .feedback
                                            .manual_code_input
                                            .read(cx)
                                            .value()
                                            .to_string();
                                        this.exchange_manual_auth_code(code, window, cx);
                                    })),
                            )
                            .child(
                                widgets::button("fb-copy-auth-url")
                                    .kind(BtnKind::Quiet)
                                    .label(i18n::t("feedback.copyUrl"))
                                    .render(p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            auth_url_copy.clone(),
                                        ));
                                        this.push_toast(
                                            i18n::t("feedback.urlCopied"),
                                            Tone::Success,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                widgets::button("fb-cancel-login")
                                    .kind(BtnKind::Quiet)
                                    .label(i18n::t("feedback.auth.cancelLogin"))
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_desktop_browser_login(cx);
                                    })),
                            ),
                    );
            }
        }

        if let Some(failed_url) = &self.feedback.fallback_url {
            let copy_url = failed_url.clone();
            card = card.child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(p.bg2)
                    .border_1()
                    .border_color(p.line)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(p.ink2)
                            .child(failed_url.clone()),
                    )
                    .child(
                        widgets::button("fb-copy-fallback-url")
                            .kind(BtnKind::Quiet)
                            .label(i18n::t("feedback.copyUrl"))
                            .render(p)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_url.clone()));
                                this.push_toast(i18n::t("feedback.urlCopied"), Tone::Success, cx);
                            })),
                    ),
            );
        }

        card
    }

    fn feedback_mine_queue_pane(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let hover_bg = p.hover;
        let mut filter_row = h_flex().gap(px(4.)).flex_wrap().items_center().flex_1().min_w_0();
        for (idx, (st, key)) in STATUS_FILTERS.iter().copied().enumerate() {
            let active = self.feedback.status_filter == st;
            filter_row = filter_row.child(
                div()
                    .id(("fb-st", idx))
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .font_weight(if active { widgets::W650 } else { widgets::W550 })
                    .bg(if active { p.accent_soft } else { p.bg2 })
                    .text_color(if active { p.accent_text } else { p.ink2 })
                    .border_1()
                    .border_color(if active { p.accent } else { p.line })
                    .when(!active, |d| d.hover(move |s| s.bg(hover_bg).text_color(p.ink)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.feedback.status_filter = st.to_string();
                        this.feedback.list_page = 1;
                        this.load_my_feedback_list_bg(window, cx);
                        cx.notify();
                    }))
                    .child(i18n::t(key)),
            );
        }

        let header = v_flex()
            .flex_none()
            .gap(px(8.))
            .p(px(12.))
            .border_b_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink2)
                            .child(format!("{} ({})", i18n::t("feedback.tab.mine"), self.feedback.list_total)),
                    )
                    .child(
                        div()
                            .id("fb-mine-refresh")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(24.))
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.load_my_feedback_list_bg(window, cx);
                            }))
                            .child(widgets::icon("refresh", true, 13.).text_color(p.ink3)),
                    ),
            )
            .child(filter_row);

        let mut list_items = v_flex().p(px(8.)).gap(px(4.));

        if self.feedback.list_loading {
            list_items = list_items.child(
                div()
                    .py(px(24.))
                    .flex()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(p.ink3)
                    .child(i18n::t("common.loading")),
            );
        } else if self.feedback.list_items.is_empty() {
            list_items = list_items.child(
                v_flex()
                    .py(px(28.))
                    .px(px(12.))
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.ink3)
                            .child(i18n::t("feedback.mine.empty")),
                    ),
            );
        } else {
            for item in &self.feedback.list_items {
                let item_id = item.id;
                let selected = self.feedback.selected_id == Some(item_id)
                    || self.feedback.detail.as_ref().is_some_and(|d| d.id == item_id);
                let cat_label = category_i18n(&item.category);
                let when = feedback_api::format_feedback_time(&item.created_at);

                list_items = list_items.child(
                    v_flex()
                        .id(("fb-item", item.id as usize))
                        .p(px(10.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .gap(px(5.))
                        .border_1()
                        .border_color(if selected { p.accent } else { p.line })
                        .bg(if selected { p.accent_soft } else { p.bg })
                        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.feedback.selected_id = Some(item_id);
                            this.load_feedback_detail_bg(item_id, window, cx);
                        }))
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .font_family(widgets::MONO_FONT)
                                        .text_color(p.ink3)
                                        .child(format!("FB-{}", item.id)),
                                )
                                .child(status_pill(p, &item.status)),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.5))
                                .font_weight(widgets::W600)
                                .text_color(p.ink)
                                .child(item.title.clone()),
                        )
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(11.))
                                .text_color(p.ink3)
                                .child(format!("{cat_label} · {when}"))
                                .when(item.public_reply_count > 0, |row| {
                                    row.child(
                                        div()
                                            .px(px(5.))
                                            .rounded(px(4.))
                                            .bg(p.bg2)
                                            .text_color(p.ink2)
                                            .child(format!("{} 条回复", item.public_reply_count)),
                                    )
                                }),
                        ),
                );
            }
        }

        v_flex()
            .w(px(284.))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(p.line)
            .child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("fb-mine-list-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.feedback.list_scroll)
                            .child(list_items),
                    )
                    .child(crate::pages::page_scrollbar(&self.feedback.list_scroll, "fb-list-sb")),
            )
            .when(self.feedback.list_total > 20, |el| {
                let (cur_page, total_pages) =
                    feedback_page_bounds(self.feedback.list_total, self.feedback.list_page, 20);
                let can_prev = cur_page > 1 && !self.feedback.list_loading;
                let can_next = cur_page < total_pages && !self.feedback.list_loading;
                let hover_bg = p.hover;
                let ink = p.ink;
                el.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .justify_between()
                        .px(px(12.))
                        .py(px(6.))
                        .border_t_1()
                        .border_color(p.line)
                        .child(
                            div()
                                .id("fb-list-prev")
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .text_size(px(12.))
                                .text_color(if can_prev { p.ink2 } else { p.ink3.opacity(0.45) })
                                .when(can_prev, |d| {
                                    d.cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(ink))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.feedback.list_page = (this.feedback.list_page - 1).max(1);
                                            this.load_my_feedback_list_bg(window, cx);
                                        }))
                                })
                                .child("‹"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(p.ink3)
                                .child(format!("{cur_page} / {total_pages}")),
                        )
                        .child(
                            div()
                                .id("fb-list-next")
                                .px(px(8.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .text_size(px(12.))
                                .text_color(if can_next { p.ink2 } else { p.ink3.opacity(0.45) })
                                .when(can_next, |d| {
                                    d.cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg).text_color(ink))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.feedback.list_page =
                                                (this.feedback.list_page + 1).min(total_pages);
                                            this.load_my_feedback_list_bg(window, cx);
                                        }))
                                })
                                .child("›"),
                        ),
                )
            })
    }

    fn feedback_mine_detail_pane(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let pane = v_flex().flex_1().min_w_0().h_full().overflow_hidden();

        if self.feedback.detail_loading {
            return pane
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("common.loading")),
                );
        }

        let Some(detail) = &self.feedback.detail else {
            return pane
                .items_center()
                .justify_center()
                .gap(px(10.))
                .child(widgets::icon("info", true, 26.).text_color(p.ink3))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.ink2)
                        .child("在左侧选择一个工单查看详情与沟通记录"),
                )
                .child(
                    widgets::button("fb-empty-new-ticket")
                        .kind(BtnKind::Quiet)
                        .label(i18n::t("feedback.tab.submit"))
                        .render(p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.feedback.tab = FeedbackTab::Submit;
                            cx.notify();
                        })),
                );
        };

        let created_at = feedback_api::format_feedback_time(&detail.created_at);
        let mut header = v_flex()
            .flex_none()
            .px(px(18.))
            .py(px(14.))
            .gap(px(6.))
            .border_b_1()
            .border_color(p.line)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(
                                div()
                                    .font_family(widgets::MONO_FONT)
                                    .child(format!("FB-{}", detail.id)),
                            )
                            .child(format!("· {} · {}", detail.source, category_i18n(&detail.category)))
                            .child(format!("· {created_at}")),
                    )
                    .child(status_pill(p, &detail.status)),
            )
            .child(
                div()
                    .text_size(px(15.5))
                    .font_weight(widgets::W650)
                    .text_color(p.ink)
                    .child(detail.title.clone()),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.ink2)
                    .child(detail.content.clone()),
            );

        if !detail.attachments.is_empty() {
            let mut att_row = h_flex().gap(px(6.)).flex_wrap().pt(px(2.));
            for att in &detail.attachments {
                let kb = (att.size_bytes as f64) / 1024.0;
                att_row = att_row.child(
                    div()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .bg(p.bg2)
                        .border_1()
                        .border_color(p.line)
                        .text_size(px(11.))
                        .font_family(widgets::MONO_FONT)
                        .text_color(p.ink2)
                        .child(format!("{} · {:.1} KiB", att.file_name, kb)),
                );
            }
            header = header.child(att_row);
        }

        let audits: Vec<_> = detail
            .status_audits
            .iter()
            .filter(|a| a.old_status != a.new_status)
            .collect();

        let mut thread_col = v_flex()
            .id("fb-thread-scroll")
            .bg(p.bg2)
            .p(px(16.))
            .gap(px(12.));

        if detail.replies.is_empty() && audits.is_empty() {
            thread_col = thread_col
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.ink3)
                        .child(i18n::t("feedback.mine.noReplies")),
                );
        } else {
            enum TimelineItem<'a> {
                Reply(&'a trovepal_core::feedback_api::FeedbackReplyItem),
                Audit(&'a trovepal_core::feedback_api::FeedbackStatusAuditItem),
            }
            let mut timeline: Vec<TimelineItem<'_>> =
                Vec::with_capacity(detail.replies.len() + audits.len());
            for r in &detail.replies {
                timeline.push(TimelineItem::Reply(r));
            }
            for a in audits {
                timeline.push(TimelineItem::Audit(a));
            }
            timeline.sort_by(|a, b| {
                let ta = match a {
                    TimelineItem::Reply(r) => r.created_at.as_str(),
                    TimelineItem::Audit(x) => x.created_at.as_str(),
                };
                let tb = match b {
                    TimelineItem::Reply(r) => r.created_at.as_str(),
                    TimelineItem::Audit(x) => x.created_at.as_str(),
                };
                ta.cmp(tb)
            });

            for item in timeline {
                match item {
                    TimelineItem::Audit(a) => {
                        let operator = if a.operator_name.trim().is_empty() {
                            "管理员".to_string()
                        } else {
                            a.operator_name.clone()
                        };
                        let when = feedback_api::format_feedback_time(&a.created_at);
                        thread_col = thread_col.child(
                            h_flex().w_full().justify_center().child(
                                h_flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .px(px(10.))
                                    .py(px(4.))
                                    .rounded_full()
                                    .bg(p.panel)
                                    .border_1()
                                    .border_color(p.line)
                                    .text_size(px(11.))
                                    .text_color(p.ink3)
                                    .child(
                                        div()
                                            .font_weight(widgets::W600)
                                            .text_color(p.ink2)
                                            .child(operator),
                                    )
                                    .child("将状态从")
                                    .child(status_pill(p, &a.old_status))
                                    .child("改为")
                                    .child(status_pill(p, &a.new_status))
                                    .child(format!("· {when}")),
                            ),
                        );
                    }
                    TimelineItem::Reply(r) => {
                        let is_admin = r.author_type == "admin";
                        let when = feedback_api::format_feedback_time(&r.created_at);
                        let avatar = div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            .size(px(28.))
                            .rounded_full()
                            .bg(p.panel)
                            .border_1()
                            .border_color(if is_admin { p.accent } else { p.line })
                            .child(widgets::icon("user", true, 14.).text_color(if is_admin {
                                p.accent_text
                            } else {
                                p.ink3
                            }));

                        let mut meta = h_flex().items_center().gap(px(6.));
                        if is_admin {
                            meta = meta
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(widgets::W600)
                                        .text_color(p.ink2)
                                        .child(r.author_name.clone()),
                                )
                                .child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(p.accent_soft)
                                        .border_1()
                                        .border_color(p.accent)
                                        .text_size(px(10.))
                                        .font_weight(widgets::W600)
                                        .text_color(p.accent_text)
                                        .child("管理员"),
                                )
                                .child(div().text_size(px(10.5)).text_color(p.ink3).child(when));
                        } else {
                            meta = meta
                                .justify_end()
                                .child(div().text_size(px(10.5)).text_color(p.ink3).child(when))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .font_weight(widgets::W600)
                                        .text_color(p.ink2)
                                        .child(r.author_name.clone()),
                                );
                        }

                        let bubble = div()
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(10.))
                            .bg(if is_admin { p.panel } else { p.accent_soft })
                            .text_size(px(12.5))
                            .text_color(p.ink)
                            .child(r.content.clone());

                        let msg_col = v_flex()
                            .max_w(px(520.))
                            .gap(px(4.))
                            .when(!is_admin, |d| d.items_end())
                            .when(is_admin, |d| d.items_start())
                            .child(meta)
                            .child(bubble);

                        let row = if is_admin {
                            h_flex()
                                .w_full()
                                .items_start()
                                .justify_start()
                                .gap(px(8.))
                                .child(avatar)
                                .child(msg_col)
                        } else {
                            h_flex()
                                .w_full()
                                .items_start()
                                .justify_end()
                                .gap(px(8.))
                                .child(msg_col)
                                .child(avatar)
                        };
                        thread_col = thread_col.child(row);
                    }
                }
            }
        }

        let footer = if detail.status == "closed" {
            h_flex()
                .flex_none()
                .px(px(18.))
                .py(px(12.))
                .border_t_1()
                .border_color(p.line)
                .bg(p.panel)
                .text_size(px(12.))
                .text_color(p.ink3)
                .child(i18n::t("feedback.mine.closed"))
        } else {
            let detail_id = detail.id;
            let reply_busy = self.feedback.reply_busy;
            v_flex()
                .flex_none()
                .px(px(16.))
                .py(px(12.))
                .gap(px(8.))
                .border_t_1()
                .border_color(p.line)
                .bg(p.panel)
                .when(detail.status == "resolved", |el| {
                    el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink2)
                            .child(i18n::t("feedback.mine.resolvedHint")),
                    )
                })
                .child(
                    h_flex()
                        .items_end()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .rounded(px(8.))
                                .bg(p.input)
                                .border_1()
                                .border_color(p.line)
                                .overflow_hidden()
                                .child(Textarea::new(&self.feedback.reply_input).bordered(false)),
                        )
                        .child(
                            widgets::button("fb-send-reply")
                                .label(if reply_busy {
                                    i18n::t("feedback.form.submitting")
                                } else {
                                    i18n::t("feedback.mine.sendReply")
                                })
                                .render(p)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.send_native_reply_bg(detail_id, window, cx);
                                })),
                        ),
                )
        };

        pane.child(header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        thread_col
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.feedback.thread_scroll),
                    )
                    .child(crate::pages::page_scrollbar(&self.feedback.thread_scroll, "fb-thread-sb")),
            )
            .child(footer)
    }

    fn feedback_diag_card(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let summary = self.collect_feedback_summary();
        let yes = i18n::t("feedback.boolYes");
        let no = i18n::t("feedback.boolNo");
        let include_logs = self.feedback.include_logs;
        let busy = self.feedback.diag_busy;

        let summary_row = h_flex()
            .gap(px(12.))
            .flex_wrap()
            .px(px(12.))
            .py(px(10.))
            .rounded(px(8.))
            .bg(p.bg2)
            .border_1()
            .border_color(p.line)
            .text_size(px(12.))
            .text_color(p.ink2)
            .child(i18n::tf("feedback.summaryVersion", &[summary.app_version().to_string()]))
            .child(i18n::tf("feedback.summaryOs", &[summary.os_info().to_string()]))
            .child(i18n::tf("feedback.summaryLocale", &[summary.locale().to_string()]))
            .child(i18n::tf("feedback.summaryRoute", &[summary.route_line().to_string()]))
            .child(i18n::tf(
                "feedback.summaryProxy",
                &[if summary.proxy_enabled() { yes.clone() } else { no.clone() }],
            ))
            .child(i18n::tf(
                "feedback.summaryGameDir",
                &[if summary.game_dir_found() { yes } else { no }],
            ))
            .child(i18n::tf(
                "feedback.summaryMods",
                &[summary.enabled_mod_count().to_string()],
            ));

        let toggle_logs = h_flex()
            .id("fb-toggle-logs")
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.feedback.include_logs = !this.feedback.include_logs;
                if !this.feedback.include_logs {
                    this.feedback.snapshot = None;
                    this.feedback.snapshot_expanded = false;
                }
                cx.notify();
            }))
            .child(
                div()
                    .size(px(16.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if include_logs { p.accent } else { p.line2 })
                    .when(include_logs, |el| el.bg(p.accent))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.))
                    .text_color(p.accent_ink)
                    .child(if include_logs { "✓" } else { "" }),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.ink)
                    .child(i18n::t("feedback.includeLogs")),
            );

        let mut card = v_flex()
            .gap(px(14.))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(widgets::W650)
                    .text_color(p.ink)
                    .child(i18n::t("feedback.diagCardTitle")),
            )
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(p.ink2)
                    .child(i18n::t("feedback.diagCardDesc")),
            )
            .child(summary_row)
            .child(toggle_logs)
            .child(
                h_flex()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        widgets::button("fb-preview-diag")
                            .label(if busy {
                                i18n::t("feedback.generating")
                            } else if self.feedback.snapshot.is_some()
                                && self.feedback.snapshot_expanded
                            {
                                i18n::t("feedback.hidePreviewBtn")
                            } else {
                                i18n::t("feedback.previewBtn")
                            })
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.feedback.diag_busy {
                                    return;
                                }
                                if let Some(snap) = &this.feedback.snapshot {
                                    if this.feedback.snapshot_expanded {
                                        this.feedback.snapshot_expanded = false;
                                        cx.notify();
                                        return;
                                    }
                                    if snap.include_logs() == this.feedback.include_logs {
                                        this.feedback.snapshot_expanded = true;
                                        cx.notify();
                                        return;
                                    }
                                }
                                this.generate_feedback_snapshot_bg(false, cx);
                            })),
                    )
                    .child(
                        widgets::button("fb-export-diag")
                            .kind(BtnKind::Quiet)
                            .icon("download")
                            .label(i18n::t("feedback.exportBtn"))
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(snap) = this.feedback.snapshot.clone() {
                                    if snap.include_logs() == this.feedback.include_logs {
                                        this.export_feedback_snapshot_bg(snap, cx);
                                        return;
                                    }
                                }
                                this.generate_feedback_snapshot_bg(true, cx);
                            })),
                    ),
            );

        if let Some(exported_path) = &self.feedback.last_exported {
            card = card.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(p.bg2)
                    .border_1()
                    .border_color(p.line)
                    .text_size(px(12.))
                    .text_color(p.ink2)
                    .child(i18n::tf("feedback.exported", std::slice::from_ref(exported_path))),
            );
        }

        if let Some(snap) = self
            .feedback
            .snapshot
            .as_ref()
            .filter(|_| self.feedback.snapshot_expanded)
        {
            let kb = (snap.byte_len() as f64) / 1024.0;
            let max_kb = (MAX_REPORT_BYTES as f64) / 1024.0;
            let preview_text: String = if snap.text().len() > 16 * 1024 {
                let mut end = 16 * 1024;
                while end > 0 && !snap.text().is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}\n… (完整内容将在提交/导出中保留)", &snap.text()[..end])
            } else {
                snap.text().to_string()
            };

            card = card.child(
                v_flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(format!("{kb:.1} KiB / {max_kb:.0} KiB")),
                    )
                    .child(
                        div()
                            .p(px(12.))
                            .rounded(px(8.))
                            .bg(p.bg2)
                            .border_1()
                            .border_color(p.line)
                            .text_size(px(11.5))
                            .text_color(p.ink)
                            .child(preview_text),
                    ),
            );
        } else {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(p.ink3)
                    .child(i18n::t("feedback.previewEmpty")),
            );
        }

        card
    }

    // ---- 账号授权与隔离逻辑 ----

    pub(crate) fn start_desktop_browser_login(&mut self, cx: &mut Context<Self>) {
        if self.feedback.auth_busy || self.feedback.session.is_some() {
            return;
        }
        let device = desktop_device_label();
        let effective_url = self.feedback_backend_url();
        let flow = PkceLoginFlow::start(&effective_url, &device);
        let url = flow.authorize_url().to_string();
        let expected_state = flow.state().to_string();
        self.feedback.pending_login = Some(flow);
        // 与后端 AuthCodeLifetime（5 分钟）对齐：超时未授权则自动恢复初始状态
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5 * 60))
                .await;
            let _ = weak.update(cx, |this, cx| {
                let is_same_pending = this
                    .feedback
                    .pending_login
                    .as_ref()
                    .is_some_and(|p| p.state() == expected_state);
                if is_same_pending {
                    this.cancel_desktop_browser_login(cx);
                    this.push_toast(i18n::t("feedback.auth.loginTimeout"), Tone::Warn, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        if let Err(e) = self.service.open_external(&url) {
            self.feedback.fallback_url = Some(url);
            self.push_toast(i18n::tf("feedback.openFailed", &[e]), Tone::Warn, cx);
        } else {
            self.feedback.fallback_url = None;
        }
        cx.notify();
    }

    pub(crate) fn cancel_desktop_browser_login(&mut self, cx: &mut Context<Self>) {
        self.feedback.pending_login = None;
        self.feedback.auth_busy = false;
        self.feedback.fallback_url = None;
        cx.notify();
    }

    /// 处理 `trovepal://auth-callback?code=...&state=...` 单实例回调。
    pub(crate) fn complete_desktop_auth_callback(
        &mut self,
        cb: DesktopAuthCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(flow) = self.feedback.pending_login.clone() else {
            self.push_toast(i18n::t("feedback.auth.stateMismatch"), Tone::Warn, cx);
            return;
        };
        if flow.state() != cb.state {
            self.push_toast(i18n::t("feedback.auth.stateMismatch"), Tone::Danger, cx);
            return;
        }
        self.finish_code_exchange_bg(cb.code, flow.code_verifier().to_string(), window, cx);
    }

    fn exchange_manual_auth_code(
        &mut self,
        code: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = code.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        let Some(flow) = self.feedback.pending_login.clone() else {
            self.push_toast(i18n::t("feedback.auth.stateMismatch"), Tone::Warn, cx);
            return;
        };
        self.feedback
            .manual_code_input
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.finish_code_exchange_bg(trimmed, flow.code_verifier().to_string(), window, cx);
    }

    fn finish_code_exchange_bg(
        &mut self,
        code: String,
        code_verifier: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feedback.auth_busy {
            return;
        }
        let backend_url = self.feedback_backend_url();
        let device = desktop_device_label();
        let Some(flow) = self.feedback.pending_login.as_ref() else {
            return;
        };
        let expected_state = flow.state().to_owned();
        let gen = self.feedback.account_gen;
        self.feedback.auth_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let origin = backend_url.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    desktop_auth::exchange_pending_code(&origin, &code, &code_verifier, &device)
                })
                .await;

            // 只有发起交换的登录流程仍在等待时才能落盘，取消后重登也有新的 state。
            let accepted = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen
                    || !login_still_pending(this.feedback.pending_login.as_ref(), &expected_state)
                {
                    return false;
                }
                this.feedback.auth_busy = false;
                let result = res.as_ref().map_err(Clone::clone).and_then(|session| {
                    desktop_auth::save_session(session)?;
                    Ok(session)
                });
                match result {
                    Ok(session) => {
                        this.replace_feedback_account(Some(session.clone()), window, cx);
                        this.push_toast(
                            i18n::tf("feedback.auth.loginSuccess", std::slice::from_ref(&session.username)),
                            Tone::Success,
                            cx,
                        );
                        true
                    }
                    Err(e) => {
                        this.push_toast(
                            i18n::tf("feedback.auth.loginFailed", &[e]),
                            Tone::Danger,
                            cx,
                        );
                        cx.notify();
                        false
                    }
                }
            });
            if let (false, Ok(session)) = (accepted.unwrap_or(false), res) {
                let revoked = cx.background_executor()
                    .spawn(async move { desktop_auth::revoke_session(&backend_url, &session) })
                    .await;
                if revoked.is_err() {
                    let _ = this.update_in(cx, |this, _, cx| {
                        this.push_toast(i18n::t("feedback.auth.revokeFailed"), Tone::Warn, cx);
                    });
                }
            }
        })
        .detach();
    }

    fn accept_feedback_session(&mut self, session: DesktopAuthSession, cx: &mut Context<Self>) {
        let rotated = self
            .feedback
            .session
            .as_ref()
            .is_none_or(|s| s.refresh_token != session.refresh_token);
        self.feedback.session = Some(session);
        // Uploads overwrite the same URL. Revalidate once per token rotation.
        if rotated {
            self.load_account_avatar(false, cx);
        }
    }

    pub(crate) fn load_account_avatar(&mut self, restore: bool, cx: &mut Context<Self>) {
        let Some(session) = self.feedback.session.clone() else {
            return;
        };
        let backend = self.feedback_backend_url();
        let gen = self.feedback.account_gen;
        let token = session.refresh_token.clone();
        cx.spawn(async move |this, cx| {
            let (session, image) = cx
                .background_executor()
                .spawn(async move {
                    let session = if restore {
                        desktop_auth::restore_profile(&backend, session)
                    } else {
                        session
                    };
                    let image = session
                        .avatar
                        .as_deref()
                        .and_then(|url| desktop_auth::fetch_avatar(&backend, url))
                        .and_then(|bytes| crate::thumbs::decode_avatar(&bytes));
                    (session, image)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(current) = this.feedback.session.as_mut() else {
                    return;
                };
                if !avatar_request_current(
                    this.feedback.account_gen,
                    gen,
                    &current.refresh_token,
                    &token,
                ) {
                    return;
                }
                if current.refresh_token != session.refresh_token {
                    *current = session;
                } else {
                    current.avatar = session.avatar;
                }
                this.feedback.avatar = image;
                cx.notify();
            });
        })
        .detach();
    }

    fn replace_feedback_account(
        &mut self,
        session: Option<DesktopAuthSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next_gen = self.feedback.account_gen.wrapping_add(1);
        // 重建输入实体，同时丢弃撤销历史、附件、快照和所有旧账号的加载标记。
        self.feedback = FeedbackUiState::for_session(session, next_gen, window, cx);
        self.fill_mod_tools_author(window, cx);
        self.load_account_avatar(false, cx);
        cx.notify();
    }

    fn end_feedback_session(&mut self, expired: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut prev = self.feedback.session.take();
        let backend_url = self.feedback_backend_url();
        self.replace_feedback_account(None, window, cx);
        match desktop_auth::take_saved_session() {
            Ok(saved) => {
                if let Some(latest) = saved {
                    prev = Some(latest);
                }
                if !expired {
                    self.push_toast(i18n::t("feedback.auth.loggedOut"), Tone::Success, cx);
                }
            }
            Err(e) => self.push_toast(e, Tone::Danger, cx),
        }
        if let (false, Some(session)) = (expired, prev) {
            cx.spawn(async move |this, cx| {
                let result = cx.background_executor()
                    .spawn(async move { desktop_auth::revoke_session(&backend_url, &session) })
                    .await;
                if result.is_err() {
                    let _ = this.update(cx, |this, cx| {
                        this.push_toast(i18n::t("feedback.auth.revokeFailed"), Tone::Warn, cx);
                    });
                }
            })
            .detach();
        }
    }

    pub(crate) fn logout_desktop_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.end_feedback_session(false, window, cx);
    }

    // ---- 原生提交 / 列表 / 详情 / 追评 ----

    fn pick_feedback_image_bg(&mut self, cx: &mut Context<Self>) {
        let gen = self.feedback.account_gen;
        cx.spawn(async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    dialog::open_file(
                        "选择截图",
                        &[("图片文件 (*.png;*.jpg;*.jpeg;*.webp)", "*.png;*.jpg;*.jpeg;*.webp")],
                    )
                })
                .await;

            let _ = this.update(cx, |this, cx| {
                if this.feedback.account_gen != gen { return; }
                if let Ok(Some(path)) = picked {
                    if this.feedback.selected_images.len() < 3 {
                        this.feedback.selected_images.push(PathBuf::from(path));
                        this.feedback.client_request_id = feedback_api::new_uuid_v4();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn submit_native_feedback_bg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.feedback.submit_busy {
            return;
        }
        let Some(session) = self.feedback.session.clone() else {
            return;
        };

        let title = self.feedback.title_input.read(cx).value().trim().to_string();
        let content = self.feedback.content_input.read(cx).value().trim().to_string();
        if title.is_empty() || content.is_empty() {
            self.push_toast(i18n::t("feedback.form.required"), Tone::Warn, cx);
            return;
        }
        let contact_raw = self.feedback.contact_input.read(cx).value().trim().to_string();
        let contact = if contact_raw.is_empty() {
            None
        } else {
            Some(contact_raw)
        };

        let summary = self.collect_feedback_summary();
        let meta = DesktopClientMeta {
            app_version: summary.app_version().to_string(),
            os: summary.os_info().to_string(),
            locale: summary.locale().to_string(),
            route_line: summary.route_line().to_string(),
            proxy_enabled: summary.proxy_enabled(),
            game_dir_found: summary.game_dir_found(),
            enabled_mod_count: summary.enabled_mod_count(),
        };
        let meta_json = serde_json::to_string(&meta).ok();

        let attach_diag = self.feedback.attach_diag;
        let existing_snap = self.feedback.snapshot.clone();
        let include_logs = self.feedback.include_logs;
        let image_paths = self.feedback.selected_images.clone();
        let category = self.feedback.category.clone();
        let req_id = self.feedback.client_request_id.clone();
        let backend_url = self.feedback_backend_url();
        let gen = self.feedback.account_gen;

        self.feedback.submit_busy = true;
        cx.notify();

        let title_input = self.feedback.title_input.clone();
        let content_input = self.feedback.content_input.clone();
        let contact_input = self.feedback.contact_input.clone();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let diag_snap = if attach_diag {
                        match existing_snap {
                            Some(s) if s.include_logs() == include_logs => Some(s),
                            _ => Some(feedback::build_diagnostic_snapshot(&summary, include_logs)),
                        }
                    } else {
                        None
                    };

                    let input = CreateFeedbackInput {
                        client_request_id: req_id,
                        category,
                        title,
                        content,
                        contact,
                        client_meta_json: meta_json,
                        image_paths,
                        diagnostic_snapshot: diag_snap,
                    };
                    feedback_api::create_feedback(&backend_url, &session, &input)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen {
                    return;
                }
                this.feedback.submit_busy = false;
                match res {
                    Ok((created, updated_sess)) => {
                        let restore_email = updated_sess.email.clone().unwrap_or_default();
                        this.accept_feedback_session(updated_sess, cx);
                        this.feedback.selected_images.clear();
                        this.feedback.client_request_id = feedback_api::new_uuid_v4();
                        title_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        content_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        contact_input.update(cx, |s, cx| s.set_value(restore_email, window, cx));
                        this.push_toast(
                            i18n::tf("feedback.form.submitOk", &[created.id.to_string()]),
                            Tone::Success,
                            cx,
                        );
                        this.feedback.tab = FeedbackTab::Mine;
                        this.load_feedback_detail_bg(created.id, window, cx);
                    }
                    Err(e) => {
                        if e == desktop_auth::SESSION_EXPIRED {
                            this.end_feedback_session(true, window, cx);
                        }
                        this.push_toast(
                            i18n::tf("feedback.form.submitFailed", &[e]),
                            Tone::Danger,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn sync_email_notify_bg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.feedback.email_notify_synced {
            return;
        }
        let Some(session) = self.feedback.session.clone() else {
            return;
        };
        self.feedback.email_notify_synced = true;
        let backend_url = self.feedback_backend_url();
        let gen = self.feedback.account_gen;
        let contact_input = self.feedback.contact_input.clone();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { feedback_api::get_email_notify(&backend_url, &session) })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen {
                    return;
                }
                if let Ok((pref, mut updated)) = res {
                    updated.email = pref.email.clone();
                    updated.email_confirmed = pref.email_confirmed;
                    updated.feedback_email_notify = pref.enabled;
                    if !matches!(desktop_auth::update_saved_profile(&updated), Ok(true)) {
                        this.feedback.email_notify_synced = false;
                        return;
                    }
                    this.accept_feedback_session(updated, cx);
                    if let Some(email) = pref.email {
                        let email_trimmed = email.trim().to_string();
                        if !email_trimmed.is_empty()
                            && contact_input.read(cx).value().trim().is_empty()
                        {
                            contact_input.update(cx, |s, cx| s.set_value(email_trimmed, window, cx));
                        }
                    }
                    cx.notify();
                } else if matches!(res, Err(ref e) if e == desktop_auth::SESSION_EXPIRED) {
                    this.end_feedback_session(true, window, cx);
                } else {
                    // 网络失败时允许下次切换回来再试
                    this.feedback.email_notify_synced = false;
                }
            });
        })
        .detach();
    }

    fn toggle_email_notify_bg(
        &mut self,
        next_enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feedback.email_notify_busy {
            return;
        }
        let Some(session) = self.feedback.session.clone() else {
            return;
        };
        let backend_url = self.feedback_backend_url();
        let gen = self.feedback.account_gen;
        self.feedback.email_notify_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    feedback_api::set_email_notify(&backend_url, &session, next_enabled)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen {
                    return;
                }
                this.feedback.email_notify_busy = false;
                match res {
                    Ok((enabled, updated)) => {
                        if !matches!(desktop_auth::update_saved_profile(&updated), Ok(true)) {
                            this.feedback.email_notify_synced = false;
                            cx.notify();
                            return;
                        }
                        this.accept_feedback_session(updated, cx);
                        this.push_toast(
                            if enabled {
                                "已开启工单动态邮件通知".to_string()
                            } else {
                                "已关闭工单动态邮件通知".to_string()
                            },
                            Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => {
                        if e == desktop_auth::SESSION_EXPIRED {
                            this.end_feedback_session(true, window, cx);
                        }
                        this.push_toast(e, Tone::Danger, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn load_my_feedback_list_bg(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.feedback.session.clone() else {
            return;
        };
        let backend_url = self.feedback_backend_url();
        let status_filter = self.feedback.status_filter.clone();
        let requested_page = self.feedback.list_page.max(1);
        let gen = self.feedback.account_gen;
        let requested_filter = status_filter.clone();
        self.feedback.list_loading = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let filter_opt = if status_filter.is_empty() {
                        None
                    } else {
                        Some(status_filter.as_str())
                    };
                    feedback_api::list_mine(&backend_url, &session, filter_opt, requested_page, 20)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen
                    || this.feedback.status_filter != requested_filter
                    || this.feedback.list_page.max(1) != requested_page
                {
                    return;
                }
                this.feedback.list_loading = false;
                match res {
                    Ok((paged, updated_sess)) => {
                        this.accept_feedback_session(updated_sess, cx);
                        this.feedback.list_items = paged.items;
                        this.feedback.list_total = paged.total;
                    }
                    Err(e) => {
                        if e == desktop_auth::SESSION_EXPIRED {
                            this.end_feedback_session(true, window, cx);
                        }
                        this.push_toast(e, Tone::Danger, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_feedback_detail_bg(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.feedback.session.clone() else {
            return;
        };
        let backend_url = self.feedback_backend_url();
        let gen = self.feedback.account_gen;
        self.feedback.detail_gen = self.feedback.detail_gen.wrapping_add(1);
        let detail_gen = self.feedback.detail_gen;
        self.feedback.reply_busy = false;
        self.feedback.reply_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.feedback.detail_loading = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { feedback_api::get_detail(&backend_url, &session, id) })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen || this.feedback.detail_gen != detail_gen {
                    return;
                }
                this.feedback.detail_loading = false;
                match res {
                    Ok((detail, updated_sess)) => {
                        this.accept_feedback_session(updated_sess, cx);
                        this.feedback.selected_id = Some(detail.id);
                        this.feedback.detail = Some(detail);
                        this.feedback.client_reply_id = feedback_api::new_uuid_v4();
                        this.feedback.thread_scroll.scroll_to_bottom();
                    }
                    Err(e) => {
                        if e == desktop_auth::SESSION_EXPIRED {
                            this.end_feedback_session(true, window, cx);
                        }
                        this.push_toast(e, Tone::Danger, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn send_native_reply_bg(
        &mut self,
        feedback_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.feedback.reply_busy {
            return;
        }
        let Some(session) = self.feedback.session.clone() else {
            return;
        };
        let content = self.feedback.reply_input.read(cx).value().trim().to_string();
        if content.is_empty() {
            return;
        }
        let reply_id = self.feedback.client_reply_id.clone();
        let backend_url = self.feedback_backend_url();
        let gen = self.feedback.account_gen;
        let reply_input = self.feedback.reply_input.clone();

        let detail_gen = self.feedback.detail_gen;
        self.feedback.reply_busy = true;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    feedback_api::add_reply(&backend_url, &session, feedback_id, &reply_id, &content)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                if this.feedback.account_gen != gen || this.feedback.detail_gen != detail_gen {
                    return;
                }
                this.feedback.reply_busy = false;
                match res {
                    Ok((reply, updated_sess)) => {
                        this.accept_feedback_session(updated_sess, cx);
                        this.feedback.client_reply_id = feedback_api::new_uuid_v4();
                        reply_input.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                        if let Some(d) = &mut this.feedback.detail {
                            if d.id == feedback_id {
                                if d.status == "resolved" {
                                    d.status = "in_progress".to_string();
                                }
                                if !d.replies.iter().any(|x| x.id == reply.id) {
                                    d.replies.push(reply);
                                }
                            }
                        }
                        this.feedback.thread_scroll.scroll_to_bottom();
                        this.push_toast(i18n::t("feedback.mine.replyOk"), Tone::Success, cx);
                    }
                    Err(e) => {
                        if e == desktop_auth::SESSION_EXPIRED {
                            this.end_feedback_session(true, window, cx);
                        }
                        this.push_toast(e, Tone::Danger, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- 本地诊断报告逻辑 ----

    fn collect_feedback_summary(&self) -> DiagnosticSummary {
        let game_dir_found = self.targets.iter().any(|t| !t.dir.trim().is_empty());
        let enabled_mod_count = self.mods.iter().filter(|m| m.enabled).count();
        DiagnosticSummary::collect(&self.cfg, game_dir_found, enabled_mod_count)
    }

    fn generate_feedback_snapshot_bg(&mut self, also_export: bool, cx: &mut Context<Self>) {
        let gen = self.feedback.account_gen;
        if self.feedback.diag_busy {
            return;
        }
        let summary = self.collect_feedback_summary();
        let include_logs = self.feedback.include_logs;
        self.feedback.diag_busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let snap = cx
                .background_executor()
                .spawn(async move { feedback::build_diagnostic_snapshot(&summary, include_logs) })
                .await;

            let _ = this.update(cx, |this, cx| {
                if this.feedback.account_gen != gen { return; }
                this.feedback.diag_busy = false;
                if snap.include_logs() && !this.feedback.include_logs {
                    this.feedback.snapshot = None;
                    this.feedback.snapshot_expanded = false;
                    cx.notify();
                    return;
                }
                if let Some(note) = snap.log_note() {
                    this.push_toast(note.to_string(), Tone::Warn, cx);
                }
                this.feedback.snapshot = Some(snap.clone());
                if !also_export {
                    this.feedback.snapshot_expanded = true;
                }
                cx.notify();
                if also_export {
                    this.export_feedback_snapshot_bg(snap, cx);
                }
            });
        })
        .detach();
    }

    fn export_feedback_snapshot_bg(&mut self, snapshot: DiagnosticSnapshot, cx: &mut Context<Self>) {
        let gen = self.feedback.account_gen;
        self.feedback.diag_busy = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { feedback::export_snapshot_to_default_dir(&snapshot) })
                .await;

            let _ = this.update(cx, |this, cx| {
                if this.feedback.account_gen != gen { return; }
                this.feedback.diag_busy = false;
                match res {
                    Ok(path) => {
                        let path_str = path.display().to_string();
                        this.feedback.last_exported = Some(path_str.clone());
                        this.push_toast(i18n::tf("feedback.exported", &[path_str]), Tone::Success, cx);
                    }
                    Err(e) => {
                        this.push_toast(i18n::tf("feedback.exportFailed", &[e]), Tone::Danger, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn avatar_request_current(
    current_gen: u64,
    requested_gen: u64,
    current_token: &str,
    requested_token: &str,
) -> bool {
    current_gen == requested_gen && current_token == requested_token
}

#[test]
fn avatar_rejects_late_results_after_account_change_or_refresh() {
    assert!(avatar_request_current(1, 1, "a", "a"));
    assert!(!avatar_request_current(2, 1, "a", "a"));
    assert!(!avatar_request_current(1, 1, "b", "a"));
}

fn login_still_pending(pending: Option<&PkceLoginFlow>, expected_state: &str) -> bool {
    pending.is_some_and(|flow| flow.state() == expected_state)
}

#[test]
fn cancelled_or_replaced_login_rejects_late_exchange() {
    let old = PkceLoginFlow::start("", "test");
    let new = PkceLoginFlow::start("", "test");
    assert!(login_still_pending(Some(&old), old.state()));
    assert!(!login_still_pending(None, old.state()));
    assert!(!login_still_pending(Some(&new), old.state()));
}

fn desktop_device_label() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Desktop".to_string());
    format!("TrovePal Tools ({host})")
}

fn status_pill(p: &Palette, status: &str) -> Div {
    let (bg, border, fg): (Hsla, Hsla, Hsla) = match status {
        "open" => (p.sky.opacity(0.14), p.sky.opacity(0.42), p.sky_text),
        "triaged" => (p.accent_soft, p.accent.opacity(0.55), p.accent_text),
        "in_progress" => (p.warn.opacity(0.14), p.warn.opacity(0.45), p.warn),
        "resolved" => (p.good.opacity(0.14), p.good.opacity(0.45), p.good_text),
        _ => (p.bg2, p.line, p.ink3),
    };
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_size(px(10.5))
        .font_weight(widgets::W600)
        .text_color(fg)
        .whitespace_nowrap()
        .child(status_i18n(status))
}

fn status_i18n(status: &str) -> String {
    match status {
        "open" => i18n::t("feedback.status.open"),
        "triaged" => i18n::t("feedback.status.triaged"),
        "in_progress" => i18n::t("feedback.status.in_progress"),
        "resolved" => i18n::t("feedback.status.resolved"),
        "closed" => i18n::t("feedback.status.closed"),
        other => other.to_string(),
    }
}

fn category_i18n(cat: &str) -> String {
    match cat {
        "bug" => i18n::t("feedback.cat.bug"),
        "feature" => i18n::t("feedback.cat.feature"),
        "translation" => i18n::t("feedback.cat.translation"),
        "mod" => i18n::t("feedback.cat.mod"),
        "other" => i18n::t("feedback.cat.other"),
        other => other.to_string(),
    }
}

fn feedback_page_bounds(total: i32, page: i32, page_size: i32) -> (i32, i32) {
    let size = page_size.max(1) as u32;
    let total_pages = ((total.max(0) as u32).div_ceil(size)).max(1) as i32;
    let cur_page = page.clamp(1, total_pages);
    (cur_page, total_pages)
}

#[cfg(test)]
mod tests {
    use super::feedback_page_bounds;

    #[test]
    fn feedback_pagination_clamps_bounds() {
        assert_eq!(feedback_page_bounds(0, 1, 20), (1, 1));
        assert_eq!(feedback_page_bounds(0, 5, 20), (1, 1));
        assert_eq!(feedback_page_bounds(20, 2, 20), (1, 1));
        assert_eq!(feedback_page_bounds(21, 0, 20), (1, 2));
        assert_eq!(feedback_page_bounds(21, 2, 20), (2, 2));
        assert_eq!(feedback_page_bounds(21, 9, 20), (2, 2));
    }
}
