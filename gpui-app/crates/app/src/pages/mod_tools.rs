//! 模组工具页：参考 TroveToolsAvalonia `TroveModToolsView.axaml` 布局。
//!
//! - 两个标签页：「模组打包」（默认）与「模组解包」
//! - 打包页采用左右双栏：左侧预览图卡片（`+` 按钮选择并实时预览），右侧模组名称/作者/版本/标签/描述
//! - 下方为「待打包文件列表」，支持直接拖入文件或文件夹、添加/移除/清空，无需先建源目录
//! - 输出路径默认自动填充当前已配置的游戏目录（若已手动修改则保留用户值）

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::gpui::RenderImage;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
    div, img, px,
};
use trovepal_core::{dialog, i18n, tmod};

use crate::overlay::Tone;
use crate::pages::{page_header, page_scrollbar, stagger};
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind, seg_opt};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ModToolsTab {
    #[default]
    Pack,
    Unpack,
}

impl ModToolsTab {
    fn id(self) -> &'static str {
        match self {
            ModToolsTab::Pack => "pack",
            ModToolsTab::Unpack => "unpack",
        }
    }

    fn from_id(id: &str) -> Self {
        match id {
            "unpack" => ModToolsTab::Unpack,
            _ => ModToolsTab::Pack,
        }
    }
}

#[derive(Clone)]
pub(crate) struct ModPackFile {
    pub trove_path: String,
    pub disk_path: PathBuf,
    pub size: u64,
}

pub(crate) struct ModToolsUiState {
    pub tab: ModToolsTab,
    pub busy: bool,
    pub warnings: Vec<String>,
    pub last_output_dir: Option<String>,
    defaults_applied: bool,

    // 打包
    pub pack_files: Vec<ModPackFile>,
    pub pack_out: Entity<InputState>,
    pub name: Entity<InputState>,
    pub author: Entity<InputState>,
    pub game_ver: Entity<InputState>,
    pub tags: Entity<InputState>,
    pub notes: Entity<InputState>,
    pub preview_path: Entity<InputState>,
    pub preview_file: Option<PathBuf>,
    pub preview_image: Option<Arc<RenderImage>>,

    // 解包
    pub unpack_src: Entity<InputState>,
    pub unpack_out: Entity<InputState>,
    pub create_override: bool,
    pub create_yaml: bool,
}

impl ModToolsUiState {
    pub(crate) fn new(window: &mut Window, cx: &mut Context<AppShell>) -> Self {
        let mk = |ph: String, window: &mut Window, cx: &mut Context<AppShell>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(ph))
        };
        Self {
            tab: ModToolsTab::Pack,
            busy: false,
            warnings: Vec::new(),
            last_output_dir: None,
            defaults_applied: false,

            pack_files: Vec::new(),
            pack_out: mk(i18n::t("tools.tmodOutPh"), window, cx),
            name: mk(i18n::t("tools.tmodName"), window, cx),
            author: mk(i18n::t("tools.tmodAuthor"), window, cx),
            game_ver: mk(i18n::t("tools.tmodGameVer"), window, cx),
            tags: mk(i18n::t("tools.tmodTags"), window, cx),
            notes: mk(i18n::t("tools.tmodNotes"), window, cx),
            preview_path: mk(i18n::t("tools.tmodPreview"), window, cx),
            preview_file: None,
            preview_image: None,

            unpack_src: mk(i18n::t("tools.tmodFilePh"), window, cx),
            unpack_out: mk(i18n::t("tools.tmodOutPh"), window, cx),
            create_override: true,
            create_yaml: true,
        }
    }
}

fn card(p: &Palette) -> Div {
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

fn group_box(p: &Palette, label: String, child: impl IntoElement) -> Div {
    v_flex()
        .w_full()
        .gap(px(6.))
        .child(
            div()
                .text_size(px(12.))
                .font_weight(widgets::W600)
                .text_color(p.ink2)
                .child(label),
        )
        .child(child)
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

fn normalize_trove_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && !seg.eq_ignore_ascii_case("override"))
        .collect::<Vec<_>>()
        .join("/")
        .to_lowercase()
}

fn collect_dropped_dir(root: &Path, dir: &Path, out: &mut Vec<ModPackFile>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_dropped_dir(root, &p, out);
        } else if ft.is_file() {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".yaml") || lower.ends_with(".yml") {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(root) {
                let trove_path = normalize_trove_path(&rel.to_string_lossy());
                if !trove_path.is_empty() {
                    let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push(ModPackFile {
                        trove_path,
                        disk_path: p,
                        size,
                    });
                }
            }
        }
    }
}

/// 解析游戏根目录 `manifest.txt`，返回 `(版本号, 官方目录集合)`。
/// 每条记录格式为 `<rel_path>:<sha1>:<size>`。
fn parse_manifest(game_dir: &Path) -> (Option<String>, HashSet<String>) {
    let mut version = None;
    let mut dirs = HashSet::new();
    let Ok(text) = std::fs::read_to_string(game_dir.join("manifest.txt")) else {
        return (None, dirs);
    };
    for (i, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if i == 0 {
            if let Some(ver) = line
                .strip_prefix("version ")
                .or_else(|| line.strip_prefix("VERSION "))
            {
                let v = ver.trim();
                if !v.is_empty() {
                    version = Some(v.to_string());
                }
            }
            continue;
        }
        let Some(rel_part) = line.split(':').next() else {
            continue;
        };
        let norm = rel_part.trim().replace('\\', "/");
        if let Some((parent, _)) = norm.rsplit_once('/') {
            let mut cur = parent;
            while !cur.is_empty() {
                if !dirs.insert(cur.to_lowercase()) {
                    break;
                }
                match cur.rsplit_once('/') {
                    Some((p, _)) => cur = p,
                    None => break,
                }
            }
        }
    }
    (version, dirs)
}

/// 严格依据 `manifest.txt` 中的官方目录列表，仅检查 `<官方目录>/override/` 下的文件。
/// 任何不在 `manifest.txt` 中记录的自建文件夹都会被忽略。
fn scan_game_overrides(game_dir: &Path, out: &mut Vec<ModPackFile>) {
    let (_, official_dirs) = parse_manifest(game_dir);
    let mut sorted_dirs: Vec<String> = official_dirs.iter().cloned().collect();
    sorted_dirs.sort();
    for rel_dir in sorted_dirs {
        let override_dir = game_dir.join(&rel_dir).join("override");
        if override_dir.is_dir() {
            collect_override_subtree(game_dir, &override_dir, &official_dirs, out);
        }
    }
}

/// 优先从 `%APPDATA%\Trove\Trove.cfg` 读取 `LastModVersion`（如 `481`），
/// 读不到时回退至 `manifest.txt` 首行版本号。
fn read_game_version(game_dir: &Path) -> Option<String> {
    if let Some(cfg_path) = trovepal_core::game::trove_cfg_path() {
        if let Ok(text) = std::fs::read_to_string(cfg_path) {
            for raw in text.lines() {
                let line = raw.trim();
                if let Some((k, v)) = line.split_once('=') {
                    if k.trim().eq_ignore_ascii_case("LastModVersion") {
                        let val = v.trim();
                        if !val.is_empty() {
                            return Some(val.to_string());
                        }
                    }
                }
            }
        }
    }
    parse_manifest(game_dir).0
}

fn collect_override_subtree(
    game_dir: &Path,
    dir: &Path,
    official_dirs: &HashSet<String>,
    out: &mut Vec<ModPackFile>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let name = ent.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if ft.is_dir() {
            // 仅继续进入 manifest.txt 中存在的官方子目录，跳过用户自建目录（如 ui/override/地图）
            if let Ok(rel) = p.strip_prefix(game_dir) {
                let stripped = normalize_trove_path(&rel.to_string_lossy());
                if official_dirs.contains(&stripped) {
                    collect_override_subtree(game_dir, &p, official_dirs, out);
                }
            }
        } else if ft.is_file() {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".yaml") || lower.ends_with(".yml") {
                continue;
            }
            if let Ok(rel) = p.strip_prefix(game_dir) {
                let trove_path = normalize_trove_path(&rel.to_string_lossy());
                if !trove_path.is_empty() {
                    let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
                    out.push(ModPackFile {
                        trove_path,
                        disk_path: p,
                        size,
                    });
                }
            }
        }
    }
}

impl AppShell {
    /// 获取当前设置的游戏根目录（优先 `service.game_dir()`，其次活跃目标目录）。
    pub(crate) fn configured_game_dir(&self) -> Option<PathBuf> {
        if let Ok(dir) = self.service.game_dir() {
            if !dir.trim().is_empty() {
                return Some(PathBuf::from(dir));
            }
        }
        let active = self.active_target();
        self.targets
            .iter()
            .find(|t| t.id == active)
            .or_else(|| self.targets.first())
            .map(|t| PathBuf::from(&t.dir))
    }

    /// 如果输入框仍为空，则填入默认路径。
    pub(crate) fn fill_if_empty(
        entity: &Entity<InputState>,
        value: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cur = entity.read(cx).value().trim().to_string();
        if cur.is_empty() {
            let s = value.to_string_lossy().to_string();
            entity.update(cx, |st, cx| st.set_value(&s, window, cx));
        }
    }

    /// 已登录时把账号用户名自动填入空的作者输入框（不覆盖用户手动输入）。
    pub(crate) fn fill_mod_tools_author(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(username) = self
            .feedback
            .session
            .as_ref()
            .map(|s| s.username.trim().to_string())
            .filter(|u| !u.is_empty())
        else {
            return;
        };
        if self.mod_tools.author.read(cx).value().trim().is_empty() {
            self.mod_tools
                .author
                .update(cx, |st, cx| st.set_value(username, window, cx));
        }
    }

    /// 进入模组工具页时自动填充基于游戏目录的默认路径（仅补空，不覆盖用户修改）。
    pub(crate) fn ensure_mod_tools_defaults(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill_mod_tools_author(window, cx);
        if self.mod_tools.defaults_applied {
            return;
        }
        let Some(game_dir) = self.configured_game_dir() else {
            return;
        };
        let mods_dir = game_dir.join("mods");
        let unpack_out = game_dir.join("mods_unpacked");

        let po = self.mod_tools.pack_out.clone();
        let uo = self.mod_tools.unpack_out.clone();
        Self::fill_if_empty(&po, &mods_dir, window, cx);
        Self::fill_if_empty(&uo, &unpack_out, window, cx);

        // 如果 mods 目录下有首个 .tmod 文件，默认选中它方便直接体验解包
        let us = self.mod_tools.unpack_src.clone();
        if us.read(cx).value().trim().is_empty() && mods_dir.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&mods_dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_file()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("tmod"))
                            .unwrap_or(false)
                    {
                        let s = p.to_string_lossy().to_string();
                        us.update(cx, |st, cx| st.set_value(&s, window, cx));
                        break;
                    }
                }
            }
        }
        // 自动从 Trove.cfg (LastModVersion) / manifest.txt 获取游戏模组版本
        let gv = self.mod_tools.game_ver.clone();
        if gv.read(cx).value().trim().is_empty() {
            if let Some(ver) = read_game_version(&game_dir) {
                gv.update(cx, |st, cx| st.set_value(&ver, window, cx));
            }
        }
        self.mod_tools.defaults_applied = true;
    }

    fn mod_tools_scan_overrides(&mut self, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let Some(game_dir) = self.configured_game_dir() else {
            self.mod_tools_set_error(i18n::t("modtools.scanOverrideNone"), cx);
            return;
        };
        let mut found = Vec::new();
        scan_game_overrides(&game_dir, &mut found);
        let mut existing: HashSet<String> = self
            .mod_tools
            .pack_files
            .iter()
            .map(|f| f.trove_path.clone())
            .collect();
        let mut added = 0usize;
        for item in found {
            if existing.insert(item.trove_path.clone()) {
                self.mod_tools.pack_files.push(item);
                added += 1;
            }
        }
        if added > 0 {
            self.mod_tools
                .pack_files
                .sort_by(|a, b| a.trove_path.cmp(&b.trove_path));
            let msg = i18n::tf("modtools.addedCount", &[added.to_string()]);
            self.push_toast(msg, Tone::Success, cx);
        } else {
            let msg = i18n::t("modtools.scanOverrideNone");
            self.push_toast(msg, Tone::Warn, cx);
        }
        cx.notify();
    }

    /// 将拖入或选择的文件/文件夹加入待打包列表（自动展开目录并按 trove_path 去重）。
    pub(crate) fn mod_tools_add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let mut incoming = Vec::new();
        for p in paths {
            if p.is_dir() {
                collect_dropped_dir(&p, &p, &mut incoming);
            } else if p.is_file() {
                let name = p
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                let lower = name.to_ascii_lowercase();
                if name.starts_with('.') || lower.ends_with(".yaml") || lower.ends_with(".yml") {
                    continue;
                }
                let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                incoming.push(ModPackFile {
                    trove_path: name.to_lowercase(),
                    disk_path: p,
                    size,
                });
            }
        }

        let mut existing: HashSet<String> = self
            .mod_tools
            .pack_files
            .iter()
            .map(|f| f.trove_path.clone())
            .collect();
        let mut added = 0usize;
        for item in incoming {
            if existing.insert(item.trove_path.clone()) {
                self.mod_tools.pack_files.push(item);
                added += 1;
            }
        }
        if added > 0 {
            self.mod_tools.pack_files.sort_by(|a, b| a.trove_path.cmp(&b.trove_path));
            let msg = i18n::tf("modtools.addedCount", &[added.to_string()]);
            self.push_toast(msg, Tone::Success, cx);
            cx.notify();
        }
    }

    pub(crate) fn page_mod_tools(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let tab = self.mod_tools.tab;
        let busy = self.mod_tools.busy;

        let tabs = widgets::segmented(
            &p,
            "modtools-tab",
            vec![
                seg_opt("pack", i18n::t("modtools.tabPack")),
                seg_opt("unpack", i18n::t("modtools.tabUnpack")),
            ],
            tab.id(),
            false,
            |this: &mut Self, id, _, cx| {
                this.mod_tools.tab = ModToolsTab::from_id(id);
                cx.notify();
            },
            cx,
        );

        let body = match tab {
            ModToolsTab::Pack => self.mod_tools_pack_view(&p, busy, cx),
            ModToolsTab::Unpack => self.mod_tools_unpack_view(&p, busy, cx),
        };

        div()
            .relative()
            .w_full()
            .h_full()
            .child(
                v_flex()
                    .id("modtools-scroll")
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_scroll)
                    .px(px(28.))
                    .pt(px(20.))
                    .pb(px(32.))
                    .gap(px(16.))
                    .child(stagger(
                        "modtools",
                        0,
                        page_header(
                            &p,
                            i18n::t("modtools.title"),
                            i18n::t("modtools.subtitle"),
                            "mods",
                        ),
                    ))
                    .child(stagger("modtools", 1, h_flex().items_center().child(tabs)))
                    .child(stagger("modtools", 2, body)),
            )
            .child(page_scrollbar(&self.page_scroll, "modtools-scrollbar"))
    }

    /// 模组打包页：参照 TroveToolsAvalonia 左图右表单，下方支持直接拖入文件/文件夹。
    fn mod_tools_pack_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let pack_out = self.mod_tools.pack_out.clone();
        let preview_img = self.mod_tools.preview_image.clone();
        let has_preview = preview_img.is_some();
        let file_count = self.mod_tools.pack_files.len();

        let left_preview = card(p)
            .w(px(360.))
            .flex_none()
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(i18n::t("modtools.previewTitle")),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .when(has_preview, |el| {
                                el.child(
                                    widgets::button("modtools-clear-img")
                                        .label(i18n::t("modtools.clearImage"))
                                        .quiet()
                                        .small()
                                        .disabled(busy)
                                        .render(p)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.mod_tools.preview_image = None;
                                            this.mod_tools.preview_file = None;
                                            this.mod_tools
                                                .preview_path
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                widgets::button("modtools-pick-img")
                                    .label("+")
                                    .tip(i18n::t("modtools.pickImage"))
                                    .small()
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.mod_tools_pick_preview(window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(210.))
                    .rounded(p.radius_sm())
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.line)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(preview_img, |el, render_img| {
                        el.child(
                            img(render_img)
                                .w_full()
                                .h_full()
                                .object_fit(ObjectFit::Contain),
                        )
                    })
                    .when(!has_preview, |el| {
                        el.child(
                            v_flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    widgets::icon("mods", !p.is_prism(), 28.)
                                        .text_color(p.ink3),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(p.ink3)
                                        .child(i18n::t("modtools.previewEmpty")),
                                ),
                        )
                    }),
            )
            .child(group_box(
                p,
                i18n::t("tools.tmodPreview"),
                Input::new(&self.mod_tools.preview_path),
            ));

        let right_fields = card(p)
            .flex_1()
            .min_w_0()
            .child(group_box(
                p,
                i18n::t("tools.tmodName"),
                Input::new(&self.mod_tools.name),
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .child(
                        div().flex_1().min_w_0().child(group_box(
                            p,
                            i18n::t("tools.tmodAuthor"),
                            Input::new(&self.mod_tools.author),
                        )),
                    )
                    .child(
                        div().w(px(150.)).flex_none().child(group_box(
                            p,
                            i18n::t("tools.tmodGameVer"),
                            Input::new(&self.mod_tools.game_ver),
                        )),
                    ),
            )
            .child(group_box(
                p,
                i18n::t("tools.tmodTags"),
                Input::new(&self.mod_tools.tags),
            ))
            .child(group_box(
                p,
                i18n::t("tools.tmodNotes"),
                Input::new(&self.mod_tools.notes),
            ));

        let files_card = card(p)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(i18n::tf("modtools.filesTitle", &[file_count.to_string()])),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                widgets::button("modtools-scan-override")
                                    .label(i18n::t("modtools.scanOverride"))
                                    .icon("refresh")
                                    .small()
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.mod_tools_scan_overrides(cx);
                                    })),
                            )
                            .child(
                                widgets::button("modtools-add-file")
                                    .label(i18n::t("modtools.addFile"))
                                    .icon("upload")
                                    .small()
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.mod_tools_add_file_dialog(window, cx);
                                    })),
                            )
                            .child(
                                widgets::button("modtools-add-folder")
                                    .label(i18n::t("modtools.addFolder"))
                                    .icon("folder")
                                    .small()
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.mod_tools_add_folder_dialog(window, cx);
                                    })),
                            )
                            .when(file_count > 0, |el| {
                                el.child(
                                    widgets::button("modtools-clear-files")
                                        .label(i18n::t("modtools.clearFiles"))
                                        .quiet()
                                        .small()
                                        .disabled(busy)
                                        .render(p)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.mod_tools.pack_files.clear();
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .when(file_count == 0, |el| {
                el.child(
                    v_flex()
                        .w_full()
                        .py(px(24.))
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .rounded(p.radius_sm())
                        .bg(p.bg)
                        .border_1()
                        .border_dashed()
                        .border_color(p.line2)
                        .child(
                            widgets::icon("upload", !p.is_prism(), 20.).text_color(p.ink3),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.ink3)
                                .child(i18n::t("modtools.filesEmpty")),
                        ),
                )
            })
            .when(file_count > 0, |el| {
                el.child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .children(self.mod_tools.pack_files.iter().enumerate().map(|(idx, f)| {
                            let rel = f.trove_path.clone();
                            let sz = fmt_bytes(f.size);
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(px(10.))
                                .px(px(10.))
                                .py(px(6.))
                                .rounded(p.radius_sm())
                                .bg(p.bg)
                                .border_1()
                                .border_color(p.line)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.5))
                                        .text_color(p.ink)
                                        .child(rel),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(11.5))
                                        .text_color(p.ink3)
                                        .child(sz),
                                )
                                .child(
                                    widgets::button(gpui_kit::ElementId::NamedInteger(
                                        "modtools-rm-file".into(),
                                        idx as u64,
                                    ))
                                    .icon("close")
                                    .quiet()
                                    .small()
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if idx < this.mod_tools.pack_files.len() {
                                            this.mod_tools.pack_files.remove(idx);
                                            cx.notify();
                                        }
                                    })),
                                )
                        })),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .items_end()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div().flex_1().min_w_0().child(group_box(
                            p,
                            i18n::t("tools.outputDir"),
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex_1().min_w_0().child(Input::new(&pack_out)))
                                .child(self.pick_folder_btn(
                                    p,
                                    "modtools-pack-out-btn",
                                    busy,
                                    pack_out.clone(),
                                    cx,
                                )),
                        )),
                    )
                    .child(
                        widgets::button("modtools-pack-run")
                            .label(i18n::t(if busy { "tools.running" } else { "tools.pack" }))
                            .icon("upload")
                            .kind(BtnKind::Primary)
                            .busy(busy)
                            .disabled(busy)
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_mod_tools_pack(cx))),
                    ),
            );

        v_flex()
            .w_full()
            .gap(px(14.))
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .gap(px(16.))
                    .child(left_preview)
                    .child(right_fields),
            )
            .child(files_card)
    }

    fn mod_tools_unpack_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let unpack_src = self.mod_tools.unpack_src.clone();
        let unpack_out = self.mod_tools.unpack_out.clone();

        card(p)
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(i18n::t("tools.tmodUnpackTitle")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.ink3)
                            .child(i18n::t("tools.tmodUnpackDesc")),
                    ),
            )
            .child(group_box(
                p,
                i18n::t("tools.sourceFile"),
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&unpack_src)))
                    .child(self.pick_file_btn(
                        p,
                        "modtools-unpack-src-btn",
                        busy,
                        unpack_src.clone(),
                        "Trove Mod",
                        "*.tmod",
                        cx,
                    )),
            ))
            .child(group_box(
                p,
                i18n::t("tools.outputDir"),
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(Input::new(&unpack_out)))
                    .child(self.pick_folder_btn(
                        p,
                        "modtools-unpack-out-btn",
                        busy,
                        unpack_out.clone(),
                        cx,
                    )),
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(16.))
                            .child(
                                widgets::check_row(
                                    p,
                                    "modtools-opt-override",
                                    i18n::t("tools.tmodOverride"),
                                    self.mod_tools.create_override,
                                    busy,
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.mod_tools.busy {
                                        this.mod_tools.create_override =
                                            !this.mod_tools.create_override;
                                        cx.notify();
                                    }
                                })),
                            )
                            .child(
                                widgets::check_row(
                                    p,
                                    "modtools-opt-yaml",
                                    i18n::t("tools.tmodYaml"),
                                    self.mod_tools.create_yaml,
                                    busy,
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.mod_tools.busy {
                                        this.mod_tools.create_yaml = !this.mod_tools.create_yaml;
                                        cx.notify();
                                    }
                                })),
                            ),
                    )
                    .child(
                        widgets::button("modtools-unpack-run")
                            .label(i18n::t(if busy { "tools.running" } else { "tools.unpack" }))
                            .icon("download")
                            .kind(BtnKind::Primary)
                            .busy(busy)
                            .disabled(busy)
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_mod_tools_unpack(cx))),
                    ),
            )
    }

    fn mod_tools_add_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let title = i18n::t("modtools.addFile");
        let task = cx.spawn_in(window, async move |weak, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { dialog::open_file(&title, &[("All files", "*.*")]) })
                .await;
            if let Ok(Some(path)) = picked {
                let _ = weak.update(cx, |this, cx| {
                    this.mod_tools_add_paths(vec![PathBuf::from(path)], cx);
                });
            }
        });
        self.push_task(task);
    }

    fn mod_tools_add_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let title = i18n::t("modtools.addFolder");
        let owner = trovepal_core::tray::main_window_handle();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { dialog::pick_folder(&title, owner) })
                .await;
            if let Ok(Some(path)) = picked {
                let _ = weak.update(cx, |this, cx| {
                    this.mod_tools_add_paths(vec![PathBuf::from(path)], cx);
                });
            }
        });
        self.push_task(task);
    }

    fn mod_tools_pick_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let title = i18n::t("modtools.pickImage");
        let preview_input = self.mod_tools.preview_path.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let picked = dialog::open_file(&title, &[("Images", "*.png;*.jpg;*.jpeg;*.webp;*.gif")])?;
                    let Some(path) = picked else {
                        return Ok::<_, String>(None);
                    };
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let decoded = crate::thumbs::decode_preview(&bytes, 380., 220.).map(|(img, _, _)| img);
                    Ok(Some((path, decoded)))
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if let Ok(Some((path, decoded))) = res {
                    let img_path = PathBuf::from(&path);
                    let file_name = img_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                    preview_input.update(cx, |s, cx| s.set_value(&file_name, window, cx));
                    this.mod_tools.preview_file = Some(img_path);
                    this.mod_tools.preview_image = decoded;
                    cx.notify();
                }
            });
        });
        self.push_task(task);
    }

    fn mod_tools_set_error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.mod_tools.busy = false;
        self.mod_tools.warnings.clear();
        self.push_toast(msg, Tone::Danger, cx);
        cx.notify();
    }

    fn run_mod_tools_unpack(&mut self, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let src = self.mod_tools.unpack_src.read(cx).value().trim().to_string();
        let out = self.mod_tools.unpack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.mod_tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        let create_override = self.mod_tools.create_override;
        let create_yaml = self.mod_tools.create_yaml;
        self.mod_tools.busy = true;
        self.mod_tools.warnings.clear();
        cx.notify();

        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    tmod::extract_to_dir(
                        &PathBuf::from(src),
                        &PathBuf::from(out),
                        create_override,
                        create_yaml,
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.mod_tools.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = format!(
                            "{} ({})",
                            i18n::tf("tools.tmodUnpackDone", &[sum.files.to_string()]),
                            fmt_bytes(sum.total_bytes),
                        );
                        let tone = if sum.warnings.is_empty() {
                            Tone::Success
                        } else {
                            Tone::Warn
                        };
                        this.mod_tools.warnings = sum.warnings;
                        this.mod_tools.last_output_dir = Some(sum.output_dir);
                        this.push_toast(msg, tone, cx);
                    }
                    Err(e) => this.mod_tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn run_mod_tools_pack(&mut self, cx: &mut Context<Self>) {
        if self.mod_tools.busy {
            return;
        }
        let out = self.mod_tools.pack_out.read(cx).value().trim().to_string();
        if out.is_empty() {
            self.mod_tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        let mut entries: Vec<(String, PathBuf)> = self
            .mod_tools
            .pack_files
            .iter()
            .map(|f| (f.trove_path.clone(), f.disk_path.clone()))
            .collect();
        let preview = normalize_trove_path(&self.mod_tools.preview_path.read(cx).value());
        // 如果选择了预览图且列表中尚无同名条目，自动一并打入 .tmod
        if let Some(pfile) = &self.mod_tools.preview_file {
            if !preview.is_empty() && !entries.iter().any(|(tp, _)| tp == &preview) {
                entries.push((preview.clone(), pfile.clone()));
            }
        }
        if entries.is_empty() {
            self.mod_tools_set_error(i18n::t("modtools.needFiles"), cx);
            return;
        }
        let name = self.mod_tools.name.read(cx).value().to_string();
        let author = self.mod_tools.author.read(cx).value().to_string();
        let game_ver = self.mod_tools.game_ver.read(cx).value().to_string();
        let tags = self.mod_tools.tags.read(cx).value().to_string();
        let notes = self.mod_tools.notes.read(cx).value().to_string();
        self.mod_tools.busy = true;
        self.mod_tools.warnings.clear();
        cx.notify();

        let out_dir = out.clone();
        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    tmod::pack_entries_to_tmod(
                        &entries,
                        &PathBuf::from(out),
                        &name,
                        &author,
                        &game_ver,
                        &tags,
                        &notes,
                        &preview,
                    )
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.mod_tools.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = i18n::tf(
                            "tools.tmodPackDone",
                            &[sum.files.to_string(), sum.output_path],
                        );
                        this.mod_tools.last_output_dir = Some(out_dir);
                        this.push_toast(format!("{} ({})", msg, fmt_bytes(sum.output_bytes)), Tone::Success, cx);
                    }
                    Err(e) => this.mod_tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }
}
