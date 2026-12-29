//! 游戏文件提取页：TFA 存档解包 / 打包（`index.tfi` + `archiveN.tfa`）。
//!
//! 已拆分为懒加载的独立 `Entity` 视图（[`ToolsPage`]），拥有自己的滚动句柄、
//! 后台任务队列与重绘边界，零启动开销。

use std::path::{Path, PathBuf};

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollHandle, StatefulInteractiveElement as _, Styled as _, Task,
    WeakEntity, Window, div, px,
};
use trovepal_core::{dialog, game_tfa, i18n};

use crate::overlay::Tone;
use crate::pages::{open_dir_in_explorer, page_header, page_scrollbar, stagger, t_shared};
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind};

pub(crate) struct ToolsPage {
    host: Option<WeakEntity<AppShell>>,
    page_scroll: ScrollHandle,
    tasks: Vec<Task<()>>,

    pub busy: bool,
    pub warnings: Vec<String>,
    pub last_output_dir: Option<String>,
    pub last_unpack_dir: Option<String>,
    defaults_applied: bool,

    // TFA 解包 / 打包
    pub tfa_unpack_src: Entity<InputState>,
    pub tfa_unpack_out: Entity<InputState>,
    pub tfa_pack_src: Entity<InputState>,
    pub tfa_pack_out: Entity<InputState>,
    pub tfa_chunk_mb: Entity<InputState>,
}

impl ToolsPage {
    pub(crate) fn new(
        host: WeakEntity<AppShell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(Some(host), window, cx)
    }

    fn new_inner(
        host: Option<WeakEntity<AppShell>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mk = |ph: gpui_kit::SharedString,
                  default: &str,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
            let def = default.to_string();
            cx.new(|cx| {
                let st = InputState::new(window, cx).placeholder(ph);
                if def.is_empty() {
                    st
                } else {
                    st.default_value(def)
                }
            })
        };
        let mut page = Self {
            host,
            page_scroll: ScrollHandle::default(),
            tasks: Vec::new(),

            busy: false,
            warnings: Vec::new(),
            last_output_dir: None,
            last_unpack_dir: None,
            defaults_applied: false,

            tfa_unpack_src: mk(t_shared("tools.tfaSourcePh"), "", window, cx),
            tfa_unpack_out: mk(t_shared("tools.tfaOutputPh"), "", window, cx),
            tfa_pack_src: mk(t_shared("tools.tfaPackSourcePh"), "", window, cx),
            tfa_pack_out: mk(t_shared("tools.tfaOutputPh"), "", window, cx),
            tfa_chunk_mb: mk("4".into(), "4", window, cx),
        };
        page.ensure_defaults(window, cx);
        page
    }

    fn push_task(&mut self, task: Task<()>) {
        self.tasks.retain(|t| !t.is_ready());
        self.tasks.push(task);
    }

    fn palette(&self, cx: &Context<Self>) -> Palette {
        self.host
            .as_ref()
            .and_then(|h| h.read_with(cx, |s, _| s.palette()).ok())
            .unwrap_or_else(|| crate::theme::palette(crate::theme::Skin::Refined, true))
    }

    fn configured_game_dir(&self, cx: &Context<Self>) -> Option<PathBuf> {
        self.host
            .as_ref()
            .and_then(|h| h.read_with(cx, |s, _| s.configured_game_dir()).ok())
            .flatten()
    }

    fn push_toast(&self, msg: String, tone: Tone, cx: &mut Context<Self>) {
        if let Some(h) = &self.host {
            let _ = h.update(cx, |s, cx| s.push_toast(msg, tone, cx));
        }
    }

    fn fill_if_empty(target: &Entity<InputState>, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if target.read(cx).value().trim().is_empty() {
            let s = path.to_string_lossy().to_string();
            target.update(cx, |st, cx| st.set_value(s, window, cx));
        }
    }

    /// 切换界面语言时刷新常驻输入框占位符。
    pub(crate) fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tfa_unpack_src
            .update(cx, |s, cx| s.set_placeholder(t_shared("tools.tfaSourcePh"), window, cx));
        self.tfa_unpack_out
            .update(cx, |s, cx| s.set_placeholder(t_shared("tools.tfaOutputPh"), window, cx));
        self.tfa_pack_src
            .update(cx, |s, cx| s.set_placeholder(t_shared("tools.tfaPackSourcePh"), window, cx));
        self.tfa_pack_out
            .update(cx, |s, cx| s.set_placeholder(t_shared("tools.tfaOutputPh"), window, cx));
    }

    /// 自动填充 TFA 默认路径（基于已配置的游戏根目录，仅补空）。
    pub(crate) fn ensure_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.defaults_applied {
            return;
        }
        let Some(game_dir) = self.configured_game_dir(cx) else {
            return;
        };

        let lang_en = game_dir.join("languages").join("en");
        let lang_zh = game_dir.join("languages").join("zh-Hans");
        let tfa_src = if lang_en.join("index.tfi").is_file() {
            lang_en
        } else if lang_zh.join("index.tfi").is_file() {
            lang_zh
        } else {
            game_dir.clone()
        };
        let tfa_unpacked = game_dir.join("extracted_tfa");
        let tfa_packed = game_dir.join("packed_tfa");

        let us = self.tfa_unpack_src.clone();
        let uo = self.tfa_unpack_out.clone();
        let ps = self.tfa_pack_src.clone();
        let po = self.tfa_pack_out.clone();
        Self::fill_if_empty(&us, &tfa_src, window, cx);
        Self::fill_if_empty(&uo, &tfa_unpacked, window, cx);
        Self::fill_if_empty(&ps, &tfa_unpacked, window, cx);
        Self::fill_if_empty(&po, &tfa_packed, window, cx);

        self.defaults_applied = true;
    }

    fn tools_tfa_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let unpack_src = self.tfa_unpack_src.clone();
        let unpack_out = self.tfa_unpack_out.clone();
        let pack_src = self.tfa_pack_src.clone();
        let pack_out = self.tfa_pack_out.clone();
        let chunk_mb = self.tfa_chunk_mb.clone();

        v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                tool_card(p)
                    .child(card_head(
                        p,
                        "download",
                        t_shared("tools.tfaUnpackTitle"),
                        t_shared("tools.tfaUnpackDesc"),
                    ))
                    .child(path_row(
                        p,
                        t_shared("tools.sourceDir"),
                        &unpack_src,
                        vec![self.pick_folder_btn(p, "tfa-unpack-src-btn", busy, unpack_src.clone(), cx)],
                    ))
                    .child(path_row(
                        p,
                        t_shared("tools.outputDir"),
                        &unpack_out,
                        vec![self.pick_folder_btn(p, "tfa-unpack-out-btn", busy, unpack_out.clone(), cx)],
                    ))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap(px(8.))
                            .when_some(self.last_unpack_dir.clone(), |el, dir| {
                                el.child(
                                    widgets::button("tfa-unpack-open-dir")
                                        .label(t_shared("tools.openOutput"))
                                        .icon("folder")
                                        .render(p)
                                        .on_click(move |_, _, _| open_dir_in_explorer(&dir)),
                                )
                            })
                            .child(
                                widgets::button("tfa-unpack-run")
                                    .label(t_shared(if busy { "tools.running" } else { "tools.unpack" }))
                                    .icon("download")
                                    .kind(BtnKind::Primary)
                                    .busy(busy)
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| this.run_tfa_unpack(cx))),
                            ),
                    ),
            )
            .child(
                tool_card(p)
                    .child(card_head(
                        p,
                        "upload",
                        t_shared("tools.tfaPackTitle"),
                        t_shared("tools.tfaPackDesc"),
                    ))
                    .child(path_row(
                        p,
                        t_shared("tools.sourceDir"),
                        &pack_src,
                        vec![self.pick_folder_btn(p, "tfa-pack-src-btn", busy, pack_src.clone(), cx)],
                    ))
                    .child(path_row(
                        p,
                        t_shared("tools.outputDir"),
                        &pack_out,
                        vec![self.pick_folder_btn(p, "tfa-pack-out-btn", busy, pack_out.clone(), cx)],
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .items_end()
                            .justify_between()
                            .gap(px(12.))
                            .child(
                                v_flex()
                                    .w(px(180.))
                                    .gap(px(5.))
                                    .child(field_label(p, t_shared("tools.tfaChunkMb")))
                                    .child(Input::new(&chunk_mb)),
                            )
                            .child(
                                widgets::button("tfa-pack-run")
                                    .label(t_shared(if busy { "tools.running" } else { "tools.pack" }))
                                    .icon("upload")
                                    .kind(BtnKind::Primary)
                                    .busy(busy)
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| this.run_tfa_pack(cx))),
                            ),
                    ),
            )
    }

    fn pick_folder_btn(
        &self,
        p: &Palette,
        id: &'static str,
        busy: bool,
        target: Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        widgets::button(id)
            .label(t_shared("tools.browseFolder"))
            .icon("folder")
            .small()
            .disabled(busy)
            .render(p)
            .on_click(cx.listener(move |this, _, window, cx| {
                let title = i18n::t("tools.browseFolder");
                let owner = trovepal_core::tray::main_window_handle();
                let target = target.clone();
                let task = cx.spawn_in(window, async move |_, cx| {
                    let picked = cx
                        .background_executor()
                        .spawn(async move { dialog::pick_folder(&title, owner) })
                        .await;
                    if let Ok(Some(path)) = picked {
                        let _ = cx.update(|window, cx| {
                            target.update(cx, |s, cx| s.set_value(&path, window, cx));
                        });
                    }
                });
                this.push_task(task);
            }))
            .into_any_element()
    }

    fn set_error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.warnings.clear();
        self.push_toast(msg, Tone::Danger, cx);
        cx.notify();
    }

    fn begin(&mut self, cx: &mut Context<Self>) {
        self.busy = true;
        self.warnings.clear();
        cx.notify();
    }

    fn run_tfa_unpack(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let src = self.tfa_unpack_src.read(cx).value().trim().to_string();
        let out = self.tfa_unpack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        self.begin(cx);
        let out_dir = out.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { game_tfa::unpack_tfa_dir(&PathBuf::from(src), &PathBuf::from(out)) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = format!(
                            "{} ({})",
                            i18n::tf(
                                "tools.tfaUnpackDone",
                                &[sum.files.to_string(), sum.archives.to_string()],
                            ),
                            fmt_bytes(sum.total_bytes),
                        );
                        let tone = if sum.warnings.is_empty() { Tone::Success } else { Tone::Warn };
                        this.warnings = sum.warnings;
                        this.last_unpack_dir = Some(out_dir.clone());
                        this.last_output_dir = Some(out_dir.clone());
                        open_dir_in_explorer(&out_dir);
                        this.push_toast(msg, tone, cx);
                    }
                    Err(e) => this.set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_tfa_pack(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let src = self.tfa_pack_src.read(cx).value().trim().to_string();
        let out = self.tfa_pack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        let limit_mb = self
            .tfa_chunk_mb
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(4);
        self.begin(cx);
        let out_dir = out.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    game_tfa::pack_tfa_dir(
                        &PathBuf::from(src),
                        &PathBuf::from(out),
                        limit_mb.saturating_mul(1024 * 1024),
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = format!(
                            "{} ({} → {})",
                            i18n::tf(
                                "tools.tfaPackDone",
                                &[sum.files.to_string(), sum.archives.to_string()],
                            ),
                            fmt_bytes(sum.uncompressed_bytes),
                            fmt_bytes(sum.compressed_bytes),
                        );
                        let tone = if sum.warnings.is_empty() { Tone::Success } else { Tone::Warn };
                        this.warnings = sum.warnings;
                        this.last_unpack_dir = Some(out_dir.clone());
                        this.last_output_dir = Some(out_dir.clone());
                        open_dir_in_explorer(&out_dir);
                        this.push_toast(msg, tone, cx);
                    }
                    Err(e) => this.set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }
}

impl Render for ToolsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette(cx);
        let busy = self.busy;
        let body = self.tools_tfa_view(&p, busy, cx);

        div()
            .relative()
            .w_full()
            .h_full()
            .child(
                v_flex()
                    .id("tools-scroll")
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll)
                    .px(px(28.))
                    .pt(px(20.))
                    .pb(px(32.))
                    .gap(px(16.))
                    .child(stagger(
                        "tools",
                        0,
                        page_header(
                            &p,
                            i18n::t("tools.title"),
                            i18n::t("tools.subtitle"),
                            "tools",
                        ),
                    ))
                    .child(stagger("tools", 1, body)),
            )
            .child(page_scrollbar(&self.page_scroll, "tools-scrollbar"))
    }
}

fn tool_card(p: &Palette) -> Div {
    let mut c = v_flex()
        .w_full()
        .gap(px(12.))
        .p(px(16.))
        .rounded(p.radius())
        .bg(p.panel)
        .border_1()
        .border_color(p.line);
    if p.is_prism() {
        c = c
            .border_2()
            .border_color(p.line2)
            .shadow(widgets::hard_shadow(p, 3.));
    }
    c
}

fn card_head(
    p: &Palette,
    icon_name: &'static str,
    title: impl Into<gpui_kit::SharedString>,
    desc: impl Into<gpui_kit::SharedString>,
) -> Div {
    v_flex()
        .gap(px(4.))
        .child(
            h_flex()
                .items_center()
                .gap(px(8.))
                .child(widgets::icon(icon_name, !p.is_prism(), 15.).text_color(p.accent_text))
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(widgets::W650)
                        .text_color(p.ink)
                        .child(title.into()),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.ink3)
                .child(desc.into()),
        )
}

fn field_label(p: &Palette, text: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(widgets::W550)
        .text_color(p.ink2)
        .child(text.into())
}

fn path_row(
    p: &Palette,
    label: impl Into<gpui_kit::SharedString>,
    input: &Entity<InputState>,
    buttons: Vec<gpui_kit::AnyElement>,
) -> Div {
    v_flex()
        .w_full()
        .gap(px(5.))
        .child(field_label(p, label))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(Input::new(input)))
                .children(buttons),
        )
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

impl AppShell {
    /// 供尚未拆出的页面（如 `mod_tools`）复用的目录选择按钮。
    pub(crate) fn pick_folder_btn(
        &self,
        p: &Palette,
        id: &'static str,
        busy: bool,
        target: Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        widgets::button(id)
            .label(t_shared("tools.browseFolder"))
            .icon("folder")
            .small()
            .disabled(busy)
            .render(p)
            .on_click(cx.listener(move |this, _, window, cx| {
                let title = i18n::t("tools.browseFolder");
                let owner = trovepal_core::tray::main_window_handle();
                let target = target.clone();
                let task = cx.spawn_in(window, async move |_, cx| {
                    let picked = cx
                        .background_executor()
                        .spawn(async move { dialog::pick_folder(&title, owner) })
                        .await;
                    if let Ok(Some(path)) = picked {
                        let _ = cx.update(|window, cx| {
                            target.update(cx, |s, cx| s.set_value(&path, window, cx));
                        });
                    }
                });
                this.push_task(task);
            }))
            .into_any_element()
    }
}
