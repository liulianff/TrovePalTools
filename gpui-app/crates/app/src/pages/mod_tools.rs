//! 模组工具页：桌面级紧凑双模式工作区（「模组打包」与「模组解析 / 解包」）。
//!
//! - 顶部标题栏右侧直接集成模式切换，页面占满可视高度、内部虚拟列表独立滚动
//! - 「模组打包」：上方左预览图 + 右元信息表，下方 `v_virtual_list` 待打包文件列表 + 底部输出栏
//! - 「模组解析 / 解包」：实时解析 `.tmod` 头部与内嵌预览图，展示元信息与可搜索包内文件清单，
//!   支持从「模组管理」一键跳转直达解析并解包

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::{VirtualListScrollHandle, h_flex, v_flex, v_virtual_list};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::gpui::{RenderImage, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Div, Entity, ExternalPaths, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _,
    Render, Subscription, Task, WeakEntity, Window, div, img, px,
};
use trovepal_core::{dialog, i18n, tmod};

use crate::overlay::Tone;
use crate::pages::{open_dir_in_explorer, page_header_with_actions, stagger};
use crate::shell::AppShell;
use crate::theme::Palette;
use crate::widgets::{self, BtnKind, seg_opt};

const PACK_ROW_H: f32 = 34.;
const INSPECT_ROW_H: f32 = 32.;
const SCROLL_STRIP_W: f32 = 14.;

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

/// 已解析的 `.tmod` 快照（供解析/解包页实时预览）。
#[derive(Clone)]
pub(crate) struct InspectedMod {
    pub file_name: String,
    pub file_bytes: u64,
    pub version: u16,
    pub title: String,
    pub author: String,
    pub game_version: String,
    pub tags: Vec<String>,
    pub notes: String,
    pub preview: Option<Arc<RenderImage>>,
    pub files: Vec<tmod::FileInfo>,
    pub total_uncompressed: u64,
}

pub(crate) struct ModToolsPage {
    host: Option<WeakEntity<AppShell>>,
    tasks: Vec<Task<()>>,
    pub tab: ModToolsTab,
    pub busy: bool,
    pub warnings: Vec<String>,
    pub last_output_dir: Option<String>,
    pub last_unpack_dir: Option<String>,
    defaults_applied: bool,

    // 打包
    pub pack_files: Vec<ModPackFile>,
    pub pack_scroll: VirtualListScrollHandle,
    pub pack_out: Entity<InputState>,
    pub name: Entity<InputState>,
    pub author: Entity<InputState>,
    pub game_ver: Entity<InputState>,
    pub tags: Entity<InputState>,
    pub notes: Entity<InputState>,
    pub preview_path: Entity<InputState>,
    pub preview_file: Option<PathBuf>,
    pub preview_image: Option<Arc<RenderImage>>,

    // 解析 / 解包
    pub unpack_src: Entity<InputState>,
    pub unpack_out: Entity<InputState>,
    pub inspect_filter: Entity<InputState>,
    pub inspect_scroll: VirtualListScrollHandle,
    pub inspected: Option<InspectedMod>,
    pub inspecting: bool,
    pub create_override: bool,
    pub create_yaml: bool,
    _subs: Vec<Subscription>,
}

impl ModToolsPage {
    pub(crate) fn new(
        host: WeakEntity<AppShell>,
        game_dir: Option<PathBuf>,
        username: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mk = |ph: gpui_kit::SharedString, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(ph))
        };
        let inspect_filter = mk(crate::pages::t_shared("modtools.fileFilterPh"), window, cx);
        let s1 = cx.subscribe_in(&inspect_filter, window, |_, _, ev, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut page = Self {
            host: Some(host),
            tasks: Vec::new(),
            tab: ModToolsTab::Pack,
            busy: false,
            warnings: Vec::new(),
            last_output_dir: None,
            last_unpack_dir: None,
            defaults_applied: false,

            pack_files: Vec::new(),
            pack_scroll: VirtualListScrollHandle::new(),
            pack_out: mk(crate::pages::t_shared("tools.tmodOutPh"), window, cx),
            name: mk(crate::pages::t_shared("tools.tmodName"), window, cx),
            author: mk(crate::pages::t_shared("tools.tmodAuthor"), window, cx),
            game_ver: mk(crate::pages::t_shared("tools.tmodGameVer"), window, cx),
            tags: mk(crate::pages::t_shared("tools.tmodTags"), window, cx),
            notes: mk(crate::pages::t_shared("tools.tmodNotes"), window, cx),
            preview_path: mk(crate::pages::t_shared("tools.tmodPreview"), window, cx),
            preview_file: None,
            preview_image: None,

            unpack_src: mk(crate::pages::t_shared("tools.tmodFilePh"), window, cx),
            unpack_out: mk(crate::pages::t_shared("tools.tmodOutPh"), window, cx),
            inspect_filter,
            inspect_scroll: VirtualListScrollHandle::new(),
            inspected: None,
            inspecting: false,
            create_override: true,
            create_yaml: true,
            _subs: vec![s1],
        };
        page.ensure_mod_tools_defaults(game_dir.as_deref(), username.as_deref(), window, cx);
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
        if let Some(h) = self.host.clone() {
            cx.defer(move |cx| {
                let _ = h.update(cx, |s, cx| s.push_toast(msg, tone, cx));
            });
        }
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
            .label(crate::pages::t_shared("tools.browseFolder"))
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

    /// 切换界面语言时刷新常驻输入框占位符。
    pub(crate) fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::pages::t_shared;
        let set_in = |e: &Entity<InputState>, key: &str, w: &mut Window, cx: &mut Context<Self>| {
            e.update(cx, |s, cx| s.set_placeholder(t_shared(key), w, cx));
        };
        set_in(&self.inspect_filter, "modtools.fileFilterPh", window, cx);
        set_in(&self.pack_out, "tools.tmodOutPh", window, cx);
        set_in(&self.name, "tools.tmodName", window, cx);
        set_in(&self.author, "tools.tmodAuthor", window, cx);
        set_in(&self.game_ver, "tools.tmodGameVer", window, cx);
        set_in(&self.tags, "tools.tmodTags", window, cx);
        set_in(&self.notes, "tools.tmodNotes", window, cx);
        set_in(&self.preview_path, "tools.tmodPreview", window, cx);
        set_in(&self.unpack_src, "tools.tmodFilePh", window, cx);
        set_in(&self.unpack_out, "tools.tmodOutPh", window, cx);
    }
}

fn card(p: &Palette) -> Div {
    let mut c = v_flex()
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
        .gap(px(5.))
        .child(
            div()
                .text_size(px(11.5))
                .font_weight(widgets::W600)
                .text_color(p.ink2)
                .child(label),
        )
        .child(child)
}

fn meta_kv(p: &Palette, k: String, v: String) -> Div {
    h_flex()
        .w_full()
        .items_start()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .flex_none()
                .text_size(px(11.5))
                .text_color(p.ink3)
                .child(k),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .text_size(px(12.))
                .font_weight(widgets::W550)
                .text_color(p.ink)
                .child(v),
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

fn normalize_trove_path(raw: &str) -> String {
    raw.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && !seg.eq_ignore_ascii_case("override"))
        .collect::<Vec<_>>()
        .join("/")
        .to_lowercase()
}

fn is_image_path(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "gif"
                )
            })
            .unwrap_or(false)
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

fn inspect_tmod_sync(path: &Path) -> Result<InspectedMod, String> {
    if !path.is_file() {
        return Err(format!("文件不存在: {}", path.display()));
    }
    let file_bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let header = tmod::read_header(path)?;
    let preview = tmod::preview_bytes(path)
        .ok()
        .and_then(|bytes| crate::thumbs::decode_preview(&bytes, 280., 160.))
        .map(|(img, _, _)| img);

    let file_name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let prop = |k: &str| {
        header
            .properties
            .get(k)
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    };
    let title = {
        let t = prop(tmod::TITLE_KEY);
        if t.is_empty() {
            path.file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        } else {
            t
        }
    };
    let tags = prop(tmod::TAGS_KEY)
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let total_uncompressed = header.files.iter().map(|f| u64::from(f.length)).sum();
    let mut files = header.files;
    files.sort_by(|a, b| a.path.cmp(&b.path));

    Ok(InspectedMod {
        file_name,
        file_bytes,
        version: header.version,
        title,
        author: prop(tmod::AUTHOR_KEY),
        game_version: prop(tmod::GAME_VERSION_KEY),
        tags,
        notes: prop(tmod::NOTES_KEY),
        preview,
        files,
        total_uncompressed,
    })
}

impl ModToolsPage {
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
    pub(crate) fn fill_mod_tools_author(
        &self,
        username: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(username) = username.map(str::trim).filter(|u| !u.is_empty()) else {
            return;
        };
        if self.author.read(cx).value().trim().is_empty() {
            self.author
                .update(cx, |st, cx| st.set_value(username.to_string(), window, cx));
        }
    }

    /// 进入模组工具页时自动填充基于游戏目录的默认路径（仅补空，不覆盖用户修改）。
    pub(crate) fn ensure_mod_tools_defaults(
        &mut self,
        game_dir: Option<&Path>,
        username: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.fill_mod_tools_author(username, window, cx);
        if self.defaults_applied {
            return;
        }
        let Some(game_dir) = game_dir else {
            return;
        };
        let mods_dir = game_dir.join("mods");
        let unpack_out = game_dir.join("mods_unpacked");

        let po = self.pack_out.clone();
        let uo = self.unpack_out.clone();
        Self::fill_if_empty(&po, &mods_dir, window, cx);
        Self::fill_if_empty(&uo, &unpack_out, window, cx);

        // 自动从 Trove.cfg (LastModVersion) / manifest.txt 获取游戏模组版本
        let gv = self.game_ver.clone();
        if gv.read(cx).value().trim().is_empty() {
            if let Some(ver) = read_game_version(game_dir) {
                gv.update(cx, |st, cx| st.set_value(&ver, window, cx));
            }
        }
        self.defaults_applied = true;
    }

    /// 从「模组管理」一键跳转到「模组工具 → 模组解析 / 解包」并立即解析该 `.tmod`。
    pub(crate) fn open_mod_inspect_path(
        &mut self,
        path: PathBuf,
        game_dir: Option<&Path>,
        username: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_mod_tools_defaults(game_dir, username, window, cx);
        self.tab = ModToolsTab::Unpack;
        let path_str = path.to_string_lossy().to_string();
        self
            .unpack_src
            .update(cx, |st, cx| st.set_value(&path_str, window, cx));
        self
            .inspect_filter
            .update(cx, |st, cx| st.set_value("", window, cx));
        self.run_mod_tools_inspect(cx);
    }

    /// 立即在后台解析 `unpack_src` 指向的 `.tmod`（预览图 + 元数据 + 文件清单）。
    pub(crate) fn run_mod_tools_inspect(&mut self, cx: &mut Context<Self>) {
        if self.inspecting {
            return;
        }
        let src = self.unpack_src.read(cx).value().trim().to_string();
        if src.is_empty() {
            self.push_toast(i18n::t("modtools.inspectEmpty"), Tone::Warn, cx);
            return;
        }
        self.inspecting = true;
        cx.notify();

        let task = cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { inspect_tmod_sync(&PathBuf::from(src)) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.inspecting = false;
                match res {
                    Ok(info) => {
                        let msg = i18n::tf(
                            "modtools.parsedToast",
                            &[info.title.clone(), info.files.len().to_string()],
                        );
                        this.inspected = Some(info);
                        this
                            .inspect_scroll
                            .set_offset(gpui_kit::point(px(0.), px(0.)));
                        this.push_toast(msg, Tone::Success, cx);
                    }
                    Err(e) => {
                        this.inspected = None;
                        this.push_toast(e, Tone::Danger, cx);
                    }
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }

    fn mod_tools_scan_overrides(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(game_dir) = self.configured_game_dir(cx) else {
            self.mod_tools_set_error(i18n::t("modtools.scanOverrideNone"), cx);
            return;
        };
        let mut found = Vec::new();
        scan_game_overrides(&game_dir, &mut found);
        let mut existing: HashSet<String> = self
            
            .pack_files
            .iter()
            .map(|f| f.trove_path.clone())
            .collect();
        let mut added = 0usize;
        for item in found {
            if existing.insert(item.trove_path.clone()) {
                self.pack_files.push(item);
                added += 1;
            }
        }
        if added > 0 {
            self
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

    /// 处理拖入：若拖入单个 `.tmod` 则自动切到解析/解包并解析；否则加入待打包文件列表。
    pub(crate) fn mod_tools_handle_drop(
        &mut self,
        paths: Vec<PathBuf>,
        game_dir: Option<&Path>,
        username: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.len() == 1
            && paths[0].is_file()
            && paths[0]
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("tmod"))
                .unwrap_or(false)
        {
            self.open_mod_inspect_path(paths[0].clone(), game_dir, username, window, cx);
            return;
        }
        self.tab = ModToolsTab::Pack;
        self.mod_tools_add_paths(paths, cx);
    }

    /// 将拖入或选择的文件/文件夹加入待打包列表（自动展开目录并按 trove_path 去重）。
    pub(crate) fn mod_tools_add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.busy {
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
            
            .pack_files
            .iter()
            .map(|f| f.trove_path.clone())
            .collect();
        let mut added = 0usize;
        for item in incoming {
            if existing.insert(item.trove_path.clone()) {
                self.pack_files.push(item);
                added += 1;
            }
        }
        if added > 0 {
            self
                .pack_files
                .sort_by(|a, b| a.trove_path.cmp(&b.trove_path));
            let msg = i18n::tf("modtools.addedCount", &[added.to_string()]);
            self.push_toast(msg, Tone::Success, cx);
            cx.notify();
        }
    }

    fn page_mod_tools(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette(cx);
        let tab = self.tab;
        let busy = self.busy || self.inspecting;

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
                this.tab = ModToolsTab::from_id(id);
                cx.notify();
            },
            cx,
        );

        let body = match tab {
            ModToolsTab::Pack => self.mod_tools_pack_view(&p, busy, cx),
            ModToolsTab::Unpack => self.mod_tools_unpack_view(&p, busy, cx),
        };

        v_flex()
            .w_full()
            .h_full()
            .px(px(28.))
            .pt(px(20.))
            .pb(px(20.))
            .gap(px(14.))
            .child(stagger(
                "modtools",
                0,
                page_header_with_actions(
                    &p,
                    i18n::t("modtools.title"),
                    i18n::t("modtools.subtitle"),
                    "mods",
                    Some(tabs.into_any_element()),
                ),
            ))
            .child(div().flex_1().min_h_0().w_full().child(body))
    }

    /// 模组打包工作区：顶部紧凑双栏（左预览图 + 右元信息表），下方自适应高度文件列表 + 底部输出栏。
    fn mod_tools_pack_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let pack_out = self.pack_out.clone();
        let preview_img = self.preview_image.clone();
        let has_preview = preview_img.is_some();
        let file_count = self.pack_files.len();
        let total_bytes: u64 = self.pack_files.iter().map(|f| f.size).sum();

        let left_preview = card(p)
            .id("modtools-preview-drop")
            .w(px(290.))
            .flex_none()
            .p(px(12.))
            .gap(px(8.))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                if let Some(p) = paths.paths().iter().find(|p| is_image_path(p)) {
                    this.mod_tools_set_preview_path(p.clone(), window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(i18n::t("modtools.previewTitle")),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .when(has_preview, |el| {
                                el.child(
                                    widgets::button("modtools-clear-img")
                                        .label(i18n::t("modtools.clearImage"))
                                        .quiet()
                                        .small()
                                        .disabled(busy)
                                        .render(p)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.preview_image = None;
                                            this.preview_file = None;
                                            this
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
                    .h(px(128.))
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
                                .gap(px(6.))
                                .child(
                                    widgets::icon("mods", !p.is_prism(), 22.).text_color(p.ink3),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.ink3)
                                        .child(i18n::t("modtools.previewEmpty")),
                                ),
                        )
                    }),
            )
            .child(Input::new(&self.preview_path));

        let right_fields = card(p)
            .flex_1()
            .min_w_0()
            .p(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(group_box(
                        p,
                        i18n::t("tools.tmodName"),
                        Input::new(&self.name),
                    )))
                    .child(div().flex_1().min_w_0().child(group_box(
                        p,
                        i18n::t("tools.tmodAuthor"),
                        Input::new(&self.author),
                    )))
                    .child(div().w(px(128.)).flex_none().child(group_box(
                        p,
                        i18n::t("tools.tmodGameVer"),
                        Input::new(&self.game_ver),
                    ))),
            )
            .child(group_box(
                p,
                i18n::t("tools.tmodTags"),
                Input::new(&self.tags),
            ))
            .child(group_box(
                p,
                i18n::t("tools.tmodNotes"),
                Input::new(&self.notes),
            ));

        let pack_sizes = Rc::new(vec![Size::new(px(0.), px(PACK_ROW_H)); file_count]);
        let p_row = *p;
        let files_card = card(p)
            .flex_1()
            .min_h_0()
            .w_full()
            .p(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(widgets::W650)
                                    .text_color(p.ink)
                                    .child(i18n::tf(
                                        "modtools.filesTitle",
                                        &[file_count.to_string()],
                                    )),
                            )
                            .when(file_count > 0, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.ink3)
                                        .child(fmt_bytes(total_bytes)),
                                )
                            }),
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
                                            this.pack_files.clear();
                                            cx.notify();
                                        })),
                                )
                            }),
                    ),
            )
            .when(file_count == 0, |el| {
                el.child(
                    v_flex()
                        .flex_1()
                        .min_h(px(90.))
                        .w_full()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .rounded(p.radius_sm())
                        .bg(p.bg)
                        .border_1()
                        .border_dashed()
                        .border_color(p.line2)
                        .child(widgets::icon("upload", !p.is_prism(), 20.).text_color(p.ink3))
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
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .size_full()
                                .pr(px(SCROLL_STRIP_W))
                                .child(
                                    v_virtual_list(
                                        cx.entity(),
                                        "modtools-pack-files-virtual",
                                        pack_sizes,
                                        move |this, visible_range, _window, cx| {
                                            visible_range
                                                .filter_map(|ix| {
                                                    let f = this.pack_files.get(ix)?;
                                                    let rel = f.trove_path.clone();
                                                    let sz = fmt_bytes(f.size);
                                                    Some(
                                                        h_flex()
                                                            .id(gpui_kit::ElementId::NamedInteger(
                                                                "modtools-pf".into(),
                                                                ix as u64,
                                                            ))
                                                            .w_full()
                                                            .h(px(PACK_ROW_H))
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(10.))
                                                            .px(px(10.))
                                                            .rounded(p_row.radius_sm())
                                                            .border_1()
                                                            .border_color(
                                                                gpui_kit::transparent_black(),
                                                            )
                                                            .hover(|s| {
                                                                s.bg(p_row.hover)
                                                                    .border_color(p_row.line)
                                                            })
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_size(px(12.5))
                                                                    .text_color(p_row.ink)
                                                                    .child(rel),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_none()
                                                                    .text_size(px(11.5))
                                                                    .text_color(p_row.ink3)
                                                                    .child(sz),
                                                            )
                                                            .child(
                                                                widgets::button(
                                                                    gpui_kit::ElementId::NamedInteger(
                                                                        "modtools-rm-file".into(),
                                                                        ix as u64,
                                                                    ),
                                                                )
                                                                .icon("close")
                                                                .quiet()
                                                                .small()
                                                                .disabled(busy)
                                                                .render(&p_row)
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        if ix < this
                                                                            
                                                                            .pack_files
                                                                            .len()
                                                                        {
                                                                            this
                                                                                .pack_files
                                                                                .remove(ix);
                                                                            cx.notify();
                                                                        }
                                                                    },
                                                                )),
                                                            ),
                                                    )
                                                })
                                                .collect::<Vec<_>>()
                                        },
                                    )
                                    .track_scroll(&self.pack_scroll),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(px(SCROLL_STRIP_W))
                                .child(
                                    gpui_kit::base::Scrollbar::new(&self.pack_scroll)
                                        .id("modtools-pack-sb")
                                        .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                                        .mode(gpui_kit::base::ScrollbarMode::Always)
                                        .viewport_from_layout()
                                        .styles(|s| {
                                            s.track(|t| t.bg(gpui_kit::transparent_black()))
                                                .track_hover(|t| {
                                                    t.bg(gpui_kit::transparent_black())
                                                })
                                                .track_active(|t| {
                                                    t.bg(gpui_kit::transparent_black())
                                                })
                                        }),
                                ),
                        ),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(p.line)
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink2)
                            .child(i18n::t("tools.outputDir")),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&pack_out)))
                    .child(self.pick_folder_btn(
                        p,
                        "modtools-pack-out-btn",
                        busy,
                        pack_out.clone(),
                        cx,
                    ))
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
            .h_full()
            .gap(px(12.))
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .items_stretch()
                    .gap(px(12.))
                    .child(left_preview)
                    .child(right_fields),
            )
            .child(files_card)
    }

    /// 模组解析 / 解包工作区：顶部路径与解包动作栏，下方左元信息预览 + 右包内文件清单。
    fn mod_tools_unpack_view(&self, p: &Palette, busy: bool, cx: &mut Context<Self>) -> Div {
        let unpack_src = self.unpack_src.clone();
        let unpack_out = self.unpack_out.clone();
        let inspecting = self.inspecting;

        let toolbar_card = card(p)
            .w_full()
            .flex_none()
            .p(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_size(px(12.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink2)
                            .child(i18n::t("tools.sourceFile")),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&unpack_src)))
                    .child(
                        widgets::button("modtools-unpack-src-btn")
                            .label(i18n::t("tools.browseFile"))
                            .icon("folder")
                            .small()
                            .disabled(busy)
                            .render(p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.mod_tools_pick_tmod_and_inspect(window, cx);
                            })),
                    )
                    .child(
                        widgets::button("modtools-inspect-run")
                            .label(i18n::t(if inspecting {
                                "modtools.inspecting"
                            } else {
                                "modtools.inspect"
                            }))
                            .icon("refresh")
                            .small()
                            .busy(inspecting)
                            .disabled(busy)
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_mod_tools_inspect(cx))),
                    )
                    .when(
                        self.inspected.is_some()
                            || !unpack_src.read(cx).value().trim().is_empty(),
                        |el| {
                            el.child(
                                widgets::button("modtools-inspect-clear")
                                    .label(i18n::t("modtools.clearFiles"))
                                    .quiet()
                                    .small()
                                    .disabled(busy)
                                    .render(p)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.inspected = None;
                                        this.last_unpack_dir = None;
                                        this
                                            .unpack_src
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        this
                                            .inspect_filter
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        cx.notify();
                                    })),
                            )
                        },
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_size(px(12.))
                            .font_weight(widgets::W600)
                            .text_color(p.ink2)
                            .child(i18n::t("tools.outputDir")),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&unpack_out)))
                    .child(self.pick_folder_btn(
                        p,
                        "modtools-unpack-out-btn",
                        busy,
                        unpack_out.clone(),
                        cx,
                    ))
                    .child(
                        widgets::check_row(
                            p,
                            "modtools-opt-override",
                            i18n::t("tools.tmodOverride"),
                            self.create_override,
                            busy,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy {
                                this.create_override = !this.create_override;
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        widgets::check_row(
                            p,
                            "modtools-opt-yaml",
                            i18n::t("tools.tmodYaml"),
                            self.create_yaml,
                            busy,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy {
                                this.create_yaml = !this.create_yaml;
                                cx.notify();
                            }
                        })),
                    )
                    .when_some(self.last_unpack_dir.clone(), |el, dir| {
                        el.child(
                            widgets::button("modtools-unpack-open-dir")
                                .label(i18n::t("tools.openOutput"))
                                .icon("folder")
                                .small()
                                .render(p)
                                .on_click(move |_, _, _| open_dir_in_explorer(&dir)),
                        )
                    })
                    .child(
                        widgets::button("modtools-unpack-run")
                            .label(i18n::t(if self.busy {
                                "tools.running"
                            } else {
                                "tools.unpack"
                            }))
                            .icon("download")
                            .kind(BtnKind::Primary)
                            .busy(self.busy)
                            .disabled(busy)
                            .render(p)
                            .on_click(cx.listener(|this, _, _, cx| this.run_mod_tools_unpack(cx))),
                    ),
            );

        let inspector_area = self.mod_tools_inspector_body(p, cx);

        v_flex()
            .w_full()
            .h_full()
            .gap(px(12.))
            .child(toolbar_card)
            .child(div().flex_1().min_h_0().w_full().child(inspector_area))
    }

    fn mod_tools_inspector_body(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let Some(info) = &self.inspected else {
            return card(p)
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .gap(px(8.))
                .child(widgets::icon("box", !p.is_prism(), 26.).text_color(p.ink3))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(p.ink3)
                        .child(i18n::t("modtools.inspectEmpty")),
                );
        };

        let preview_img = info.preview.clone();
        let has_preview = preview_img.is_some();
        let left_info = card(p)
            .w(px(290.))
            .h_full()
            .flex_none()
            .p(px(12.))
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .h(px(150.))
                    .rounded(p.radius_sm())
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.line)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_some(preview_img, |el, rimg| {
                        el.child(img(rimg).w_full().h_full().object_fit(ObjectFit::Contain))
                    })
                    .when(!has_preview, |el| {
                        el.child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.ink3)
                                .child(i18n::t("modtools.noPreview")),
                        )
                    }),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(info.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(p.ink3)
                            .child(info.file_name.clone()),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(px(5.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(p.line)
                    .when(!info.author.is_empty(), |el| {
                        el.child(meta_kv(p, i18n::t("tools.tmodAuthor"), info.author.clone()))
                    })
                    .when(!info.game_version.is_empty(), |el| {
                        el.child(meta_kv(
                            p,
                            i18n::t("tools.tmodGameVer"),
                            info.game_version.clone(),
                        ))
                    })
                    .child(meta_kv(
                        p,
                        "TMOD".to_string(),
                        format!(
                            "v{} · {} / {}",
                            info.version,
                            fmt_bytes(info.file_bytes),
                            fmt_bytes(info.total_uncompressed)
                        ),
                    )),
            )
            .when(!info.tags.is_empty(), |el| {
                el.child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap(px(4.))
                        .children(info.tags.iter().map(|t| {
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(p.radius_sm())
                                .bg(p.accent_soft)
                                .text_size(px(11.))
                                .text_color(p.accent_text)
                                .child(t.clone())
                        })),
                )
            })
            .when(!info.notes.is_empty(), |el| {
                el.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .pt(px(6.))
                        .border_t_1()
                        .border_color(p.line)
                        .text_size(px(12.))
                        .text_color(p.ink2)
                        .child(info.notes.clone()),
                )
            });

        let q = self
            
            .inspect_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let matched: Rc<Vec<usize>> = Rc::new(
            info.files
                .iter()
                .enumerate()
                .filter(|(_, f)| q.is_empty() || f.path.to_lowercase().contains(&q))
                .map(|(i, _)| i)
                .collect(),
        );
        let matched_len = matched.len();
        let row_sizes = Rc::new(vec![Size::new(px(0.), px(INSPECT_ROW_H)); matched_len]);
        let p_row = *p;

        let right_files = card(p)
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(12.))
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .flex_none()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(13.))
                            .font_weight(widgets::W650)
                            .text_color(p.ink)
                            .child(i18n::tf(
                                "modtools.archiveFiles",
                                &[matched_len.to_string()],
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.inspect_filter)),
                    ),
            )
            .when(matched_len == 0, |el| {
                el.child(
                    div()
                        .flex_1()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("modtools.noFilesMatch")),
                )
            })
            .when(matched_len > 0, |el| {
                el.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(
                            div()
                                .size_full()
                                .pr(px(SCROLL_STRIP_W))
                                .child(
                                    v_virtual_list(
                                        cx.entity(),
                                        "modtools-inspect-files-virtual",
                                        row_sizes,
                                        move |this, visible_range, _window, _cx| {
                                            let Some(info) = &this.inspected else {
                                                return Vec::new();
                                            };
                                            visible_range
                                                .filter_map(|ix| {
                                                    let fi = *matched.get(ix)?;
                                                    let item = info.files.get(fi)?;
                                                    Some(
                                                        h_flex()
                                                            .id(gpui_kit::ElementId::NamedInteger(
                                                                "modtools-if".into(),
                                                                ix as u64,
                                                            ))
                                                            .w_full()
                                                            .h(px(INSPECT_ROW_H))
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(10.))
                                                            .px(px(10.))
                                                            .rounded(p_row.radius_sm())
                                                            .border_1()
                                                            .border_color(
                                                                gpui_kit::transparent_black(),
                                                            )
                                                            .hover(|s| {
                                                                s.bg(p_row.hover)
                                                                    .border_color(p_row.line)
                                                            })
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .whitespace_nowrap()
                                                                    .text_ellipsis()
                                                                    .text_size(px(12.))
                                                                    .text_color(p_row.ink)
                                                                    .child(item.path.clone()),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_none()
                                                                    .text_size(px(11.))
                                                                    .text_color(p_row.ink3)
                                                                    .child(fmt_bytes(u64::from(
                                                                        item.length,
                                                                    ))),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_none()
                                                                    .text_size(px(11.))
                                                                    .text_color(p_row.ink3)
                                                                    .child(format!(
                                                                        "0x{:08X}",
                                                                        item.hash
                                                                    )),
                                                            ),
                                                    )
                                                })
                                                .collect::<Vec<_>>()
                                        },
                                    )
                                    .track_scroll(&self.inspect_scroll),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(px(SCROLL_STRIP_W))
                                .child(
                                    gpui_kit::base::Scrollbar::new(&self.inspect_scroll)
                                        .id("modtools-inspect-sb")
                                        .axis(gpui_kit::base::ScrollbarAxis::Vertical)
                                        .mode(gpui_kit::base::ScrollbarMode::Always)
                                        .viewport_from_layout()
                                        .styles(|s| {
                                            s.track(|t| t.bg(gpui_kit::transparent_black()))
                                                .track_hover(|t| {
                                                    t.bg(gpui_kit::transparent_black())
                                                })
                                                .track_active(|t| {
                                                    t.bg(gpui_kit::transparent_black())
                                                })
                                        }),
                                ),
                        ),
                )
            });

        h_flex()
            .w_full()
            .h_full()
            .gap(px(12.))
            .child(left_info)
            .child(right_files)
    }

    fn mod_tools_pick_tmod_and_inspect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.inspecting {
            return;
        }
        let title = i18n::t("tools.browseFile");
        let task = cx.spawn_in(window, async move |weak, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move { dialog::open_file(&title, &[("Trove Mod", "*.tmod")]) })
                .await;
            if let Ok(Some(path)) = picked {
                let _ = weak.update_in(cx, |this, window, cx| {
                    this
                        .unpack_src
                        .update(cx, |s, cx| s.set_value(&path, window, cx));
                    this.run_mod_tools_inspect(cx);
                });
            }
        });
        self.push_task(task);
    }

    fn mod_tools_add_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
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
        if self.busy {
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

    fn mod_tools_set_preview_path(
        &mut self,
        img_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let preview_input = self.preview_path.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let bytes = std::fs::read(&img_path).map_err(|e| e.to_string())?;
                    let decoded =
                        crate::thumbs::decode_preview(&bytes, 280., 160.).map(|(img, _, _)| img);
                    Ok::<_, String>((img_path, decoded))
                })
                .await;
            let _ = weak.update_in(cx, |this, window, cx| match res {
                Ok((img_path, decoded)) => {
                    let file_name = img_path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                    preview_input.update(cx, |s, cx| s.set_value(&file_name, window, cx));
                    this.preview_file = Some(img_path);
                    this.preview_image = decoded;
                    cx.notify();
                }
                Err(e) => this.push_toast(e, Tone::Danger, cx),
            });
        });
        self.push_task(task);
    }

    fn mod_tools_pick_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let title = i18n::t("modtools.pickImage");
        let preview_input = self.preview_path.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let picked = dialog::open_file(
                        &title,
                        &[("Images", "*.png;*.jpg;*.jpeg;*.webp;*.gif")],
                    )?;
                    let Some(path) = picked else {
                        return Ok::<_, String>(None);
                    };
                    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                    let decoded =
                        crate::thumbs::decode_preview(&bytes, 280., 160.).map(|(img, _, _)| img);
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
                    this.preview_file = Some(img_path);
                    this.preview_image = decoded;
                    cx.notify();
                }
            });
        });
        self.push_task(task);
    }

    fn mod_tools_set_error(&mut self, msg: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.warnings.clear();
        self.push_toast(msg, Tone::Danger, cx);
        cx.notify();
    }

    fn run_mod_tools_unpack(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let src = self.unpack_src.read(cx).value().trim().to_string();
        let out = self.unpack_out.read(cx).value().trim().to_string();
        if src.is_empty() || out.is_empty() {
            self.mod_tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        let create_override = self.create_override;
        let create_yaml = self.create_yaml;
        self.busy = true;
        self.warnings.clear();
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
                this.busy = false;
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
                        this.warnings = sum.warnings;
                        this.last_unpack_dir = Some(sum.output_dir.clone());
                        this.last_output_dir = Some(sum.output_dir.clone());
                        open_dir_in_explorer(&sum.output_dir);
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
        if self.busy {
            return;
        }
        let out = self.pack_out.read(cx).value().trim().to_string();
        if out.is_empty() {
            self.mod_tools_set_error(i18n::t("tools.needPaths"), cx);
            return;
        }
        let mut entries: Vec<(String, PathBuf)> = self
            
            .pack_files
            .iter()
            .map(|f| (f.trove_path.clone(), f.disk_path.clone()))
            .collect();
        let preview = normalize_trove_path(&self.preview_path.read(cx).value());
        if let Some(pfile) = &self.preview_file {
            if !preview.is_empty() && !entries.iter().any(|(tp, _)| tp == &preview) {
                entries.push((preview.clone(), pfile.clone()));
            }
        }
        if entries.is_empty() {
            self.mod_tools_set_error(i18n::t("modtools.needFiles"), cx);
            return;
        }
        let name = self.name.read(cx).value().to_string();
        let author = self.author.read(cx).value().to_string();
        let game_ver = self.game_ver.read(cx).value().to_string();
        let tags = self.tags.read(cx).value().to_string();
        let notes = self.notes.read(cx).value().to_string();
        self.busy = true;
        self.warnings.clear();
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
                this.busy = false;
                match res {
                    Ok(sum) => {
                        let msg = i18n::tf(
                            "tools.tmodPackDone",
                            &[sum.files.to_string(), sum.output_path],
                        );
                        this.last_output_dir = Some(out_dir);
                        this.push_toast(
                            format!("{} ({})", msg, fmt_bytes(sum.output_bytes)),
                            Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.mod_tools_set_error(e, cx),
                }
                cx.notify();
            });
        });
        self.push_task(task);
    }
}

impl Render for ModToolsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.page_mod_tools(window, cx)
    }
}
