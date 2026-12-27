//! 文件工具页：TFA 存档解包/打包、语言文件 (.binfab) 解包/打包。
//!
//! 模组（.tmod）解包/打包已移至「模组 → 模组工具」([`crate::pages::mod_tools`])。
//! 所有路径默认自动从当前设置的游戏目录推导。

use std::path::PathBuf;

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use trovepal_core::{dialog, game_binfab, game_tfa, i18n};

use crate::overlay::Tone;
use crate::pages::{page_header, page_scrollbar, stagger};
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind, seg_opt};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ToolsTab {
    #[default]
    Tfa,
    Lang,
}

impl ToolsTab {
    fn id(self) -> &'static str {
        match self {
            ToolsTab::Tfa => "tfa",
            ToolsTab::Lang => "lang",
        }
    }

    fn from_id(id: &str) -> Self {
        match id {
            "lang" => ToolsTab::Lang,
            _ => ToolsTab::Tfa,
        }
    }
}

pub(crate) struct ToolsUiState {
    pub tab: ToolsTab,
    pub busy: bool,
    pub warnings: Vec<String>,
    pub last_output_dir: Option<String>,
    defaults_applied: bool,

    // TFA 解包 / 打包
    pub tfa_unpack_src: Entity<InputState>,
    pub tfa_unpack_out: Entity<InputState>,
    pub tfa_pack_src: Entity<InputState>,
    pub tfa_pack_out: Entity<InputState>,
    pub tfa_chunk_mb: Entity<InputState>,

    // 语言文件 (.binfab) 解包 / 打包
    pub binfab_unpack_src: Entity<InputState>,
    pub binfab_unpack_out: Entity<InputState>,
    pub binfab_pack_src: Entity<InputState>,
    pub binfab_pack_out: Entity<InputState>,
}

impl ToolsUiState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let mk = |ph: String, default: &str, window: &mut Window, cx: &mut Context<AppShell>| {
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
        Self {
            tab: ToolsTab::Tfa,
            busy: false,
            warnings: Vec::new(),
            last_output_dir: None,
            defaults_applied: false,

            tfa_unpack_src: mk(i18n::t("tools.tfaSourcePh"), "", window, cx),
            tfa_unpack_out: mk(i18n::t("tools.tfaOutputPh"), "", window, cx),
            tfa_pack_src: mk(i18n::t("tools.tfaPackSourcePh"), "", window, cx),
            tfa_pack_out: mk(i18n::t("tools.tfaOutputPh"), "", window, cx),
            tfa_chunk_mb: mk("50".to_string(), "50", window, cx),

            binfab_unpack_src: mk(i18n::t("tools.binfabSrcPh"), "", window, cx),
            binfab_unpack_out: mk(i18n::t("tools.binfabOutPh"), "", window, cx),
            binfab_pack_src: mk(i18n::t("tools.binfabJsonPh"), "", window, cx),
            binfab_pack_out: mk(i18n::t("tools.tfaOutputPh"), "", window, cx),
        }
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

fn card_head(p: &Palette, icon_name: &'static str, title: String, desc: String) -> Div {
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
                        .child(title),
                ),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(p.ink3)
                .child(desc),
        )
}

fn field_label(p: &Palette, text: String) -> Div {
    div()
        .text_size(px(12.))
        .font_weight(widgets::W550)
        .text_color(p.ink2)
        .child(text)
}

fn path_row(
    p: &Palette,
    label: String,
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
    /// 自动填充 TFA 与语言文件的默认路径（基于已配置的游戏根目录，仅补空）。
    pub(crate) fn ensure_tools_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.defaults_applied {
            return;
        }
        let Some(game_dir) = self.configured_game_dir() else {
            return;
        };

        // TFA 解包源：优先含 index.tfi 的 languages/en 或 languages/zh-Hans，否则游戏根目录
        let lang_en = game_dir.join("languages").join("en");
        let lang_zh = game_dir.join("languages").join("zh-Hans");
        let tfa_src = if lang_en.join("index.tfi").is_file() {
            lang_en.clone()
        } else if lang_zh.join("index.tfi").is_file() {
            lang_zh.clone()
        } else {
            game_dir.clone()
        };
        let tfa_unpacked = game_dir.join("extracted_tfa");
        let tfa_packed = game_dir.join("packed_tfa");

        let us = self.tools.tfa_unpack_src.clone();
        let uo = self.tools.tfa_unpack_out.clone();
        let ps = self.tools.tfa_pack_src.clone();
        let po = self.tools.tfa_pack_out.clone();
        Self::fill_if_empty(&us, &tfa_src, window, cx);
        Self::fill_if_empty(&uo, &tfa_unpacked, window, cx);
        Self::fill_if_empty(&ps, &tfa_unpacked, window, cx);
        Self::fill_if_empty(&po, &tfa_packed, window, cx);

        // 语言 (.binfab) 默认路径
        let binfab_src = if lang_zh.is_dir() {
            lang_zh
        } else if lang_en.is_dir() {
            lang_en
        } else if game_dir.join("languages").is_dir() {
            game_dir.join("languages")
        } else {
            game_dir.clone()
        };
        let binfab_json_dir = game_dir.join("binfab_json");
        let binfab_json_file = if binfab_json_dir.join("zh-Hans.json").is_file() {
            binfab_json_dir.join("zh-Hans.json")
        } else if binfab_json_dir.join("en.json").is_file() {
            binfab_json_dir.join("en.json")
        } else {
            binfab_json_dir.join("export.json")
        };
        let binfab_out = game_dir.join("binfab_out");

        let bs = self.tools.binfab_unpack_src.clone();
        let bo = self.tools.binfab_unpack_out.clone();
        let bjs = self.tools.binfab_pack_src.clone();
        let bpo = self.tools.binfab_pack_out.clone();
        Self::fill_if_empty(&bs, &binfab_src, window, cx);
        Self::fill_if_empty(&bo, &binfab_json_dir, window, cx);
        Self::fill_if_empty(&bjs, &binfab_json_file, window, cx);
        Self::fill_if_empty(&bpo, &binfab_out, window, cx);

        self.tools.defaults_applied = true;
    }

    pub(crate) fn page_tools(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let tab = self.tools.tab;
        let busy = self.tools.busy;

        let tabs = widgets::segmented(
            &p,
            "tools-tab",
            vec![
                seg_opt("tfa", i18n::t("tools.tabTfa")),
                seg_opt("lang", i18n::t("tools.tabLang")),
            ],
            tab.id(),
            false,
            |this: &mut Self, id, _, cx| {
                this.tools.tab = ToolsTab::from_id(id);
                cx.notify();
            },
            cx,
        );

        let body: Div = match tab {
            ToolsTab::Tfa => self.tools_tfa_view(&p, busy, cx),
            ToolsTab::Lang => self.tools_lang_view(&p, busy, cx),
        };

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
                    .child(stagger("tools", 1, h_flex().items_center().child(tabs)))
                    .child(stagger("tools", 2, body)),
            )
            .child(page_scrollbar(&self.page_scroll, "tools-scrollbar"))
    }

    fn tools_tfa_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let unpack_src = self.tools.tfa_unpack_src.clone();
        let unpack_out = self.tools.tfa_unpack_out.clone();
        let pack_src = self.tools.tfa_pack_src.clone();
        let pack_out = self.tools.tfa_pack_out.clone();
        let chunk_mb = self.tools.tfa_chunk_mb.clone();

        v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                tool_card(p)
                    .child(card_head(
                        p,
                        "download",
                        i18n::t("tools.tfaUnpackTitle"),
                        i18n::t("tools.tfaUnpackDesc"),
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.sourceDir"),
                        &unpack_src,
                        vec![self.pick_folder_btn(p, "tfa-unpack-src-btn", busy, unpack_src.clone(), cx)],
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.outputDir"),
                        &unpack_out,
                        vec![self.pick_folder_btn(p, "tfa-unpack-out-btn", busy, unpack_out.clone(), cx)],
                    ))
                    .child(
                        h_flex().justify_end().child(
                            widgets::button("tfa-unpack-run")
                                .label(i18n::t(if busy { "tools.running" } else { "tools.unpack" }))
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
                        i18n::t("tools.tfaPackTitle"),
                        i18n::t("tools.tfaPackDesc"),
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.sourceDir"),
                        &pack_src,
                        vec![self.pick_folder_btn(p, "tfa-pack-src-btn", busy, pack_src.clone(), cx)],
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.outputDir"),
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
                                    .child(field_label(p, i18n::t("tools.tfaChunkMb")))
                                    .child(Input::new(&chunk_mb)),
                            )
                            .child(
                                widgets::button("tfa-pack-run")
                                    .label(i18n::t(if busy { "tools.running" } else { "tools.pack" }))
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

    fn tools_lang_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let unpack_src = self.tools.binfab_unpack_src.clone();
        let unpack_out = self.tools.binfab_unpack_out.clone();
        let pack_src = self.tools.binfab_pack_src.clone();
        let pack_out = self.tools.binfab_pack_out.clone();

        v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                tool_card(p)
                    .child(card_head(
                        p,
                        "download",
                        i18n::t("tools.binfabUnpackTitle"),
                        i18n::t("tools.binfabUnpackDesc"),
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.sourceFile"),
                        &unpack_src,
                        vec![
                            self.pick_file_btn(
                                p,
                                "binfab-unpack-file-btn",
                                busy,
                                unpack_src.clone(),
                                "BinFab",
                                "*.binfab",
                                cx,
                            ),
                            self.pick_folder_btn(
                                p,
                                "binfab-unpack-dir-btn",
                                busy,
                                unpack_src.clone(),
                                cx,
                            ),
                        ],
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.outputDir"),
                        &unpack_out,
                        vec![self.pick_folder_btn(
                            p,
                            "binfab-unpack-out-btn",
                            busy,
                            unpack_out.clone(),
                            cx,
                        )],
                    ))
                    .child(
                        h_flex().justify_end().child(
                            widgets::button("binfab-unpack-run")
                                .label(i18n::t(if busy { "tools.running" } else { "tools.unpack" }))
                                .icon("download")
                                .kind(BtnKind::Primary)
                                .busy(busy)
                                .disabled(busy)
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| this.run_binfab_unpack(cx))),
                        ),
                    ),
            )
            .child(
                tool_card(p)
                    .child(card_head(
                        p,
                        "upload",
                        i18n::t("tools.binfabPackTitle"),
                        i18n::t("tools.binfabPackDesc"),
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.sourceFile"),
                        &pack_src,
                        vec![self.pick_file_btn(
                            p,
                            "binfab-pack-file-btn",
                            busy,
                            pack_src.clone(),
                            "JSON",
                            "*.json",
                            cx,
                        )],
                    ))
                    .child(path_row(
                        p,
                        i18n::t("tools.outputDir"),
                        &pack_out,
                        vec![self.pick_folder_btn(
                            p,
                            "binfab-pack-out-btn",
                            busy,
                            pack_out.clone(),
                            cx,
                        )],
                    ))
                    .child(
                        h_flex().justify_end().child(
                            widgets::button("binfab-pack-run")
                                .label(i18n::t(if busy { "tools.running" } else { "tools.pack" }))
                                .icon("upload")
                                .kind(BtnKind::Primary)
                                .busy(busy)
                                .disabled(busy)
                                .render(p)
                                .on_click(cx.listener(|this, _, _, cx| this.run_binfab_pack(cx))),
                        ),
                    ),
            )
    }

    pub(crate) fn pick_folder_btn(
        &self,
        p: &Palette,
        id: &'static str,
        busy: bool,
        target: Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        widgets::button(id)
            .label(i18n::t("tools.browseFolder"))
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

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pick_file_btn(
        &self,
        p: &Palette,
        id: &'static str,
        busy: bool,
        target: Entity<InputState>,
        filter_name: &'static str,
        filter_pat: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        widgets::button(id)
            .label(i18n::t("tools.browseFile"))
            .icon("folder")
            .small()
            .disabled(busy)
            .render(p)
            .on_click(cx.listener(move |this, _, window, cx| {
                let title = i18n::t("tools.browseFile");
                let target = target.clone();
                let task = cx.spawn_in(window, async move |_, cx| {
                    let picked = cx
                        .background_executor()
                        .spawn(async move { dialog::open_file(&title, &[(filter_name, filter_pat)]) })
                        .await;
                    if let Ok(Some(path)) = picked {
                        let _ = cx.update(|window, cx| {
                            target.update(cx, |s, cx| s.set_value(path, window, cx));
                        });
                    }
                });
                this.push_task(task);
            }))
            .into_any_element()
    }

    fn tools_set_error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.tools.busy = false;
        self.tools.warnings.clear();
        self.push_toast(msg, Tone::Danger, cx);
        cx.notify();
    }

    fn tools_begin(&mut self, cx: &mut Context<Self>) {
        self.tools.busy = true;
        self.tools.warnings.clear();
        cx.notify();
    }

    fn run_tfa_unpack(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let src = self.tools.tfa_unpack_src.read(cx).value().trim().to_string();
        let out = self.tools.tfa_unpack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        self.tools_begin(cx);
        let out_dir = out.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { game_tfa::unpack_tfa_dir(&PathBuf::from(src), &PathBuf::from(out)) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.tools.busy = false;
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
                        this.tools.warnings = sum.warnings;
                        this.tools.last_output_dir = Some(out_dir);
                        this.push_toast(msg, tone, cx);
                    }
                    Err(e) => this.tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_tfa_pack(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let src = self.tools.tfa_pack_src.read(cx).value().trim().to_string();
        let out = self.tools.tfa_pack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        let limit_mb = self
            .tools
            .tfa_chunk_mb
            .read(cx)
            .value()
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|&v| v > 0)
            .unwrap_or(50);
        self.tools_begin(cx);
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
                this.tools.busy = false;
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
                        this.tools.warnings = sum.warnings;
                        this.tools.last_output_dir = Some(out_dir);
                        this.push_toast(msg, tone, cx);
                    }
                    Err(e) => this.tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_binfab_unpack(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let src = self.tools.binfab_unpack_src.read(cx).value().trim().to_string();
        let out = self.tools.binfab_unpack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        self.tools_begin(cx);
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    game_binfab::unpack_binfab_to_json(&PathBuf::from(src), &PathBuf::from(out))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.tools.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = i18n::tf(
                            "tools.binfabUnpackDone",
                            &[sum.files.to_string(), sum.entries.to_string()],
                        );
                        let out_parent = PathBuf::from(&sum.output_path)
                            .parent()
                            .map(|p| p.to_string_lossy().to_string());
                        this.tools.last_output_dir = out_parent;
                        this.push_toast(format!("{msg} → {}", sum.output_path), Tone::Success, cx);
                    }
                    Err(e) => this.tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_binfab_pack(&mut self, cx: &mut Context<Self>) {
        if self.tools.busy {
            return;
        }
        let src = self.tools.binfab_pack_src.read(cx).value().trim().to_string();
        let out = self.tools.binfab_pack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        self.tools_begin(cx);
        let out_dir = out.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    game_binfab::pack_json_to_binfab(&PathBuf::from(src), &PathBuf::from(out))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.tools.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = i18n::tf(
                            "tools.binfabPackDone",
                            &[sum.files.to_string(), sum.entries.to_string()],
                        );
                        this.tools.last_output_dir = Some(out_dir);
                        this.push_toast(msg, Tone::Success, cx);
                    }
                    Err(e) => this.tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }
}
