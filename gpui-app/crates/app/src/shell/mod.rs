//! 应用外壳：侧栏导航、内容区、状态栏，以及后台任务的调度。
//!
//! 对应 mygo 的 `internal/view/shell.go`：导航项、状态点和文案都从同一套
//! i18n 键渲染；差别是这里用 GPUI Kit 的组件与主题令牌，不再自绘像素。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::base::{h_flex, v_flex};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, InputState},
};
use gpui_kit::gpui::RenderImage;
use gpui_kit::{
    AppContext as _, Context, Entity, ExternalPaths, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _,
    Render, SharedString, Styled as _, Subscription, Task, Window, div, prelude::FluentBuilder as _,
    px,
};
use crate::prompts::{ConfirmAsk, GameAsk, GameRunAsk, GateState, InfoAsk, Toast, UpdateAsk};

/// 暂未开放 SWF 工具入口：点击时弹「敬请期待」提示窗。
pub(crate) const SWF_TOOL_LOCKED: bool = true;
use trovepal_core::gamedir::ModTarget;
use trovepal_core::service::{Event, FontSnapshot, Service};
use trovepal_core::updater::{RunMode, State};
use trovepal_core::{config, game, i18n, modcatalog, mods as core_mods};

mod accel;
mod actions;
mod app_update;
mod chrome;
mod clock;
mod overlays;


gpui_kit::actions!(trovepal, [GoMain, GoMods, GoCatalog, GoSettings, GoAbout, ToggleTheme, CloseOverlay]);

/// 应用更新后台检查周期（成功/失败都按它退避）
const APP_UPDATE_INTERVAL: Duration = Duration::from_secs(12 * 3600);
/// 窗口重新获得焦点时的最小检查间隔（避免频繁 alt-tab 触发请求）
const APP_UPDATE_FOCUS_MIN: Duration = Duration::from_secs(6 * 3600);

/// 大图预览浮层的内容。
pub(crate) struct PreviewImage {
    pub name: String,
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
}

/// 字体预览浮层：字体已经注册进文本系统，剩下只是拿 family 渲染样例。
pub(crate) struct FontPreview {
    pub file: String,
    pub family: String,
}

/// 应用自更新的界面状态。
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum AppUpdateState {
    Idle,
    Checking,
    /// 已下载并验签通过，等待用户确认重启
    Ready,
    Installing,
    Failed(String),
}

/// 网站验证码反代的界面状态（运行时，不持久化）。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum CaptchaUi {
    Stopped,
    Starting,
    Running(String),
    Error(String),
}

impl CaptchaUi {
    pub(crate) fn is_on(&self) -> bool {
        matches!(self, CaptchaUi::Running(_) | CaptchaUi::Starting)
    }
}

/// 页面。侧栏顺序固定；Ctrl+1..4 对应主页/模组/设置/关于，下载页用 Ctrl+5。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Main,
    Launch,
    Mods,
    Catalog,
    ModTools,
    Tools,
    LangParser,
    Swf,
    Settings,
    Feedback,
    About,
}

/// 设置页的 tab 分类。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum SettingsTab {
    #[default]
    General,
    Accel,
    Look,
    Install,
    Data,
}

impl SettingsTab {
    pub(crate) fn id(self) -> &'static str {
        match self {
            SettingsTab::General => "general",
            SettingsTab::Accel => "accel",
            SettingsTab::Look => "look",
            SettingsTab::Install => "install",
            SettingsTab::Data => "data",
        }
    }

    pub(crate) fn from_id(id: &str) -> Self {
        match id {
            "accel" => SettingsTab::Accel,
            "look" => SettingsTab::Look,
            "install" => SettingsTab::Install,
            "data" => SettingsTab::Data,
            _ => SettingsTab::General,
        }
    }
}

impl Page {
}

/// 模组配置编辑器持有的状态（自绘 overlay,对齐 web 配置编辑器弹窗）。
pub(crate) struct CfgEdit {
    pub file: String,
    pub target: String,
    pub truncated: bool,
    /// 表单/文本双视图（modcfg.viewForm/viewText）,默认表单;解析失败/截断时文本
    pub view_form: bool,
    /// 文本视图内容
    pub text: Entity<gpui_kit::base::input::EditorState>,
    /// 表单字段:按出现顺序与解析出的 key=value 一一对应
    pub fields: Vec<CfgField>,
    /// 打开时的原文（判定"未修改"禁用保存）
    pub origin: String,
    /// 编辑器内备份区是否展开（对齐 web backupsOpen）
    pub backups_open: bool,
}

/// 表单视图的单个 key=value 字段。
///
/// 值超长（>80 字符，对齐 web 阈值）时用多行 Textarea 承载以便换行查看，
/// 短值仍是单行 Input——统一经 AnyInputState 持有。`h` 是多行字段的当前
/// 高度（拖拽调高用,Rc<Cell> 供窗口级鼠标事件直接改写）。
pub(crate) struct CfgField {
    pub key: String,
    pub value: gpui_kit::component::input::AnyInputState,
    pub h: std::rc::Rc<std::cell::Cell<f32>>,
}

/// 正在拖拽调高的表单字段状态(见 cfg.rs 的拖拽把手)。
pub(crate) struct CfgFieldResize {
    pub h: std::rc::Rc<std::cell::Cell<f32>>,
    pub start_y: f32,
    pub start_h: f32,
}

/// set_enabled 只需要目标的冲突表和直接冲突项的作者，不复制其他模组的冲突图。
fn toggle_metadata(
    mods: &[core_mods::Mod],
    file: &str,
    enable: bool,
) -> Vec<core_mods::EnabledMeta> {
    let Some(target) = mods.iter().find(|m| m.file_name.eq_ignore_ascii_case(file)) else {
        return Vec::new();
    };
    let mut known = vec![core_mods::EnabledMeta {
        file_name: target.file_name.clone(),
        author: target.author.clone(),
        conflicts: if enable {
            target.conflicts.clone()
        } else {
            Vec::new()
        },
    }];
    if enable && !target.conflicts.is_empty() {
        // scan 直接从同一列表取冲突文件名，大小写与列表一致。
        let names: HashSet<_> = target.conflicts.iter().collect();
        known.extend(
            mods.iter()
                .filter(|m| names.contains(&m.file_name))
                .map(|m| core_mods::EnabledMeta {
                    file_name: m.file_name.clone(),
                    author: m.author.clone(),
                    conflicts: Vec::new(),
                }),
        );
    }
    known
}

fn sync_enabled(mods: &mut [core_mods::Mod], disabled: &HashMap<String, String>) -> bool {
    let mut changed = false;
    for m in mods {
        let enabled = !disabled.contains_key(&m.file_name);
        changed |= m.enabled != enabled;
        m.enabled = enabled;
    }
    changed
}

struct WakeSignal {
    state: Arc<(std::sync::Mutex<WakeState>, std::sync::Condvar)>,
}

struct WakeState {
    pending: bool,
    closed: bool,
}

impl WakeSignal {
    fn new() -> Self {
        Self {
            state: Arc::new((
                std::sync::Mutex::new(WakeState {
                    pending: false,
                    closed: false,
                }),
                std::sync::Condvar::new(),
            )),
        }
    }

    fn notifier(&self) -> Arc<dyn Fn() + Send + Sync> {
        let state = Arc::clone(&self.state);
        Arc::new(move || {
            let (lock, cvar) = &*state;
            if let Ok(mut g) = lock.lock() {
                g.pending = true;
                cvar.notify_one();
            }
        })
    }

    fn wait(&self, timeout: Duration) -> bool {
        let (lock, cvar) = &*self.state;
        let Ok(mut g) = lock.lock() else {
            return false;
        };
        if !g.pending && !g.closed {
            if let Ok((ng, _)) = cvar.wait_timeout(g, timeout) {
                g = ng;
            } else {
                return false;
            }
        }
        g.pending = false;
        !g.closed
    }
}

impl Drop for WakeSignal {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut g) = lock.lock() {
            g.closed = true;
            cvar.notify_all();
        }
    }
}

pub struct AppShell {
    #[cfg(feature = "swf")]
    swf: Option<Entity<crate::swf::Workspace>>,
    pub(crate) service: Arc<Service>,
    pub(crate) page: Page,
    /// 设置页当前 tab（通用/网络加速/外观/安装/数据）
    pub(crate) settings_tab: SettingsTab,
    pub(crate) state: State,
    pub(crate) cfg: config::Config,
    pub(crate) targets: Vec<ModTarget>,
    pub(crate) mods: Vec<core_mods::Mod>,
    pub(crate) mods_loading: bool,
    mods_reload_revision: u64,
    /// 启禁状态修订号。跨写入的快照可能过时，不能直接回填。
    mods_toggle_revision: u64,
    pub(crate) mods_error: Option<String>,
    pub(crate) langs: Vec<game::LangInfo>,
    pub(crate) fonts: Option<FontSnapshot>,
    pub(crate) search: Entity<InputState>,
    /// 模组下载页（Trovesaurus 目录）状态
    pub(crate) catalog: crate::pages::catalog::CatalogState,
    /// 问题反馈与本地诊断状态
    pub(crate) feedback: crate::pages::feedback::FeedbackUiState,
    /// 文件工具（TFA）懒加载独立视图
    pub(crate) tools: Option<Entity<crate::pages::tools::ToolsPage>>,
    /// 语言解析（直接浏览 TFA / binfab）懒加载独立视图
    pub(crate) lang_parser: Option<Entity<crate::pages::lang_parser::LangParserPage>>,
    /// 模组工具（打包 / 解包）懒加载独立视图
    pub(crate) mod_tools: Option<Entity<crate::pages::mod_tools::ModToolsPage>>,
    pub(crate) custom_live: Entity<InputState>,
    pub(crate) custom_pts: Entity<InputState>,
    pub(crate) github_proxy_input: Entity<InputState>,
    pub(crate) busy: bool,
    pub(crate) note: Option<SharedString>,
    /// 文件监听当前挂载的目标（跟随模组页查看目标,空=未监听）
    watch_target: String,
    window_visible: bool,
    /// toast 历史（最多 100 条,状态栏信息按钮查看）
    pub(crate) toast_log: Vec<(crate::overlay::Tone, String, String)>,
    /// 消息记录浮层
    pub(crate) log_open: bool,
    /// 程序内诊断日志查看器（设置页「打开日志」）
    pub(crate) diag_open: bool,
    /// 整个 gpui.log 原文（行数统计用）
    pub(crate) diag_full: String,
    /// 只读代码编辑器：原生行号 + 自定义按级别着色，支持选中/Ctrl+C
    pub(crate) diag_ta: Option<Entity<gpui_kit::base::input::EditorState>>,
    pub(crate) diag_line_count: usize,
    /// 模组列表防抖：文件变化事件到达时刻,250ms 后合并刷新
    mods_reload_at: Option<std::time::Instant>,
    chrome: ChromeViews,
    pub(crate) mods_controls: Entity<ModControls>,
    pub(crate) mods_viewport: Entity<ModViewport>,
    pub(crate) row_text: HashMap<usize, crate::pages::mods::RowText>,
    /// 以本次扫描的原始索引为键，筛选和排序后仍能复用；每次替换列表时清空。
    pub(crate) thumbs: HashMap<usize, Option<Arc<RenderImage>>>,
    thumb_loading: bool,
    pub(crate) preview_cache: Arc<crate::thumbs::PreviewCache>,
    preview_request: u64,
    /// 虚拟列表和滚动条共享位置，每行高度按普通行 / 冲突展开行预先计算。
    pub(crate) mods_scroll: gpui_kit::base::VirtualListScrollHandle,
    pub(crate) mods_item_sizes: std::rc::Rc<Vec<gpui_kit::gpui::Size<gpui_kit::Pixels>>>,
    mods_scroll_override: Option<gpui_kit::Pixels>,
    mods_conflicts_sizes_for: Option<String>,
    /// 页面级滚动位置（主页 / 设置 / 关于 共用）。
    /// 共用一个句柄是有意的：切页时统一归顶，避免"进设置页还停在上次的位置"。
    pub(crate) page_scroll: gpui_kit::ScrollHandle,
    /// 游戏是否在运行：运行中禁止启禁/切语言
    pub(crate) game_running: bool,
    /// 旧版（Inno）安装列表，设置页展示
    pub(crate) legacy: Vec<trovepal_core::game_legacy::LegacyISSInstall>,
    /// 更早期的 Go/Wails 版残留安装
    pub(crate) legacy_early: Vec<trovepal_core::legacy_migrate::LegacyInstall>,
    /// 直升残留:当前 exe 目录 = 旧版安装目录(注册表条目/旧卸载器还在,
    /// 程序本体已是新程序),走清理而非卸载
    pub(crate) legacy_residue: Option<trovepal_core::legacy_migrate::LegacyResidue>,
    /// 首跑自迁移在途(防重复触发;迁移会把本进程换掉,不设持久锁)
    pub(crate) migrate_busy: bool,
    /// 上面两项的探测时刻：注册表全量枚举要 150ms 左右，按 TTL 缓存复用
    legacy_at: Option<std::time::Instant>,
    /// 旧版安装探测是否在途（防止连点重复扫描）
    /// 旧版安装探测的 in-flight 时间戳（不是 bool）：
    /// 后台任务若被 Task::drop 取消或内部 panic，`update` 回调不会执行，
    /// bool 会永久卡 true → 之后再也不会重新探测。用时间戳 + 兜底超时自愈。
    legacy_inflight: Option<std::time::Instant>,
    /// 进程是否以管理员身份运行（启动时算一次，渲染时读字段）
    pub(crate) elevated: bool,
    /// 正在编辑的模组配置
    pub(crate) cfg_edit: Option<CfgEdit>,
    /// 正在拖拽调高的表单字段(None=未在拖拽)
    pub(crate) cfg_field_resize: Option<CfgFieldResize>,
    /// 模组配置管理器列表弹窗（web cfgManagerOpen）
    pub(crate) cfg_mgr_open: bool,
    /// 大图预览（点击缩略图打开）
    pub(crate) preview: Option<PreviewImage>,
    /// 安装后字体文件名无法自动确定时的待选状态
    pub(crate) pending_font: Option<trovepal_core::updater::PendingFontChoice>,
    /// 展开行时加载的配置备份，`cfg_backups_for` 记录它属于哪个模组
    pub(crate) cfg_backups: Vec<trovepal_core::modconfig::ModCfgBackup>,
    pub(crate) cfg_backups_for: Option<String>,
    /// 退出确认弹窗
    pub(crate) quit_open: bool,
    /// 下载前发现游戏在运行
    pub(crate) game_ask: Option<GameAsk>,
    /// 切语言/字体前发现游戏在运行
    pub(crate) game_run: Option<GameRunAsk>,
    /// 危险操作确认
    pub(crate) confirm: Option<ConfirmAsk>,
    /// 单按钮提示弹窗（如「敬请期待」）
    pub(crate) info_ask: Option<InfoAsk>,
    /// 应用更新提示
    pub(crate) update_ask: Option<UpdateAsk>,
    /// 更新日志滚动句柄
    pub(crate) update_notes_scroll: gpui_kit::ScrollHandle,
    /// 首启门（未检测到游戏目录）
    pub(crate) gate: GateState,
    /// 首启门里手填游戏路径的输入框（校验通过直接落成自定义目标）
    pub(crate) gate_path: Entity<InputState>,
    /// 首启探测到多个游戏目录：弹选择框（选择前不进入主界面操作）
    pub(crate) choose_open: bool,
    /// 选择框里当前选中的目标 id
    pub(crate) choose_sel: String,
    /// 更新器安装期等游戏关闭（对齐 mygo GameConfirmModal）
    pub(crate) update_wait: Option<crate::prompts::GameWait>,
    /// 右下角 toast 队列
    pub(crate) toasts: Vec<Toast>,
    pub(crate) next_toast_id: u64,
    /// 「已收到托盘」的气泡本次运行只弹一次
    pub(crate) tray_hint_shown: bool,
    /// 托盘 tooltip 缓存：变了才 NIM_MODIFY
    tray_tip: String,
    /// 窗口是否最大化（每帧从 window 读，标题栏图标随状态切换）
    maximized: bool,
    /// 字形方块用的 file→family 注册表（主页字体列）
    pub(crate) font_families: std::collections::HashMap<String, String>,
    /// 旧版卸载进行中（横幅按钮锁定）
    pub(crate) legacy_busy: bool,
    /// 应用缓存占用统计（None=尚未统计）
    pub(crate) cache_usage: Option<trovepal_core::appdata::CacheUsage>,
    cache_usage_inflight: Option<std::time::Instant>,
    /// 清理缓存后台任务进行中
    pub(crate) cache_clearing: bool,
    /// 模组筛选：状态 0=全部 1=已启用 2=已禁用；分类；作者；仅冲突；排序
    pub(crate) mods_status: u8,
    pub(crate) mods_tag: String,
    pub(crate) mods_author: String,
    pub(crate) mods_conflict_only: bool,
    /// true=按名称排序，false=按时间
    pub(crate) mods_sort_name: bool,
    pub(crate) mods_sort_desc: bool,
    /// 模组页临时查看的目标（不落盘；离开页恢复活跃目标档案）
    pub(crate) mods_view_target: Option<String>,
    /// 模组列表「视图签名」：筛选/搜索/排序/目标任一变化都会变，
    /// 渲染时对比它来决定要不要把列表拉回顶部（见 `maybe_reset_mods_scroll`）。
    pub(crate) mods_view_sig: u64,
    /// `mods` 数据的修订号：每次装载/清空 +1。用于让列表缓存也感知数据变化。
    pub(crate) mods_rev: u64,
    /// 过滤+排序后的列表缓存（每帧复用；原来每帧 clone 100 个 Mod + 排序 ≈130µs）
    pub(crate) mods_list_cache: std::rc::Rc<Vec<usize>>,
    /// 缓存对应的签名（`mods_view_sig` + `mods_rev`）
    mods_list_sig: u64,
    /// 模组页视图模式：false=列表，true=网格
    pub(crate) mods_view_grid: bool,
    /// 模组页当前原地展开的模组文件名
    pub(crate) mods_expanded: Option<String>,
    /// 模组页右侧检查器的高清预览图（避免直接放大 96px 缩略图发糊）
    pub(crate) mods_inspector_preview: Option<(String, Arc<gpui_kit::RenderImage>)>,
    /// 模组页底部详情卡片描述区的滚动句柄
    pub(crate) mods_desc_scroll: gpui_kit::ScrollHandle,
    /// 冲突明细展开的行
    pub(crate) mods_conflicts_open: Option<String>,
    /// 模组页行内「有更新」:`本地模组名 -> Trovesaurus mod id`(哈希被反查到
    /// 且非最新才收录)。None=还没算过;服务端没应答时降级(空表)且不落签名,
    /// 下次触发重试。
    pub(crate) mods_update: Option<HashMap<String, String>>,
    /// 「有更新」筛选:只显示上述集合里的模组
    pub(crate) mods_update_only: bool,
    /// 集合重算计数:集合变化时让列表缓存失效(不影响滚动位置)
    mods_update_rev: u64,
    mods_update_sig: u64,
    mods_update_busy: bool,
    /// 删除确认浮层（对齐 mygo deleteConfirmModal）
    pub(crate) mod_delete_ask: Option<String>,
    /// 启用冲突确认浮层（对齐 mygo enableConflictModal）
    pub(crate) mod_conflict_ask: Option<(String, Vec<String>)>,
    /// 启禁在途的文件集合（防连点）
    pub(crate) mod_toggle_busy: std::collections::HashSet<String>,
    /// 设置页「已保存」徽章时间戳
    pub(crate) saved_at: Option<std::time::Instant>,
    /// 开机自启是否被 Windows 启动应用或安全软件禁用
    pub(crate) autostart_blocked: bool,
    /// hosts 加速：当前块状态（是否存在/UU 冲突）
    pub(crate) hosts_status: trovepal_core::hosts::Status,
    /// hosts 加速后台操作在途（检测/应用/还原/启动）
    pub(crate) hosts_busy: bool,
    /// 本次会话最近一次探测结果（设置页/主页展示）
    pub(crate) hosts_last: Option<trovepal_core::hosts::Detection>,
    /// 启动与反作弊自检在途
    pub(crate) launch_diag_busy: bool,
    /// 最近一次启动与反作弊自检报告
    pub(crate) launch_diag_report: Option<trovepal_core::launch_diag::LaunchDiagReport>,
    /// 动态 ETW 抓拍在途
    pub(crate) launch_etw_busy: bool,
    /// ETW 手动停止信号文件路径
    pub(crate) launch_etw_stop_file: Option<std::path::PathBuf>,
    /// 最近一次 ETW 抓拍结果
    pub(crate) launch_etw_result: Option<trovepal_core::launch_diag::EtwCaptureResult>,
    /// 抓拍明细是否展开
    pub(crate) launch_etw_expanded: bool,
    /// 抓拍明细只读文本框（支持鼠标划选与 Ctrl+C 复制）
    pub(crate) launch_etw_ta: Option<Entity<gpui_kit::base::input::EditorState>>,
    /// 验证结论在途
    pub(crate) launch_verify_busy: bool,
    /// 最近一次验证结论结果
    pub(crate) launch_verify_result: Option<trovepal_core::launch_diag::VerifyConclusionResult>,
    /// 冲突驱动停用/恢复在途
    pub(crate) launch_driver_busy: bool,
    /// 已备份（曾被 TrovePal 停用）的冲突驱动清单
    pub(crate) launch_driver_backups: Vec<trovepal_core::launch_diag::DriverBackupEntry>,
    /// 驱动禁用未能热停或恢复后需要重启电脑的持久提示
    pub(crate) launch_driver_reboot_notice: Option<String>,
    /// 网站验证码反代：界面状态
    pub(crate) captcha_ui: CaptchaUi,
    /// 用户期望开启（UAC 等待期间保持“启动中”）
    captcha_want_on: bool,
    /// 启停/清理在途（按钮 busy）
    pub(crate) captcha_busy: bool,
    captcha_action_at: Option<Instant>,
    /// 本机 Root 是否已安装持久 CA（UI 展示/卸载）
    pub(crate) captcha_cert_installed: bool,
    /// hosts 仍有残留（helper 死后）
    pub(crate) captcha_residual: bool,
    /// 界面语言清单(设置页进页时扫描)
    pub(crate) ui_langs: Vec<trovepal_core::i18n::UILang>,
    /// 检查到的新版本（关于页 / 更新弹窗共用）
    pub(crate) app_update: Option<trovepal_core::selfupdate::AppUpdate>,
    /// 自更新流程状态
    pub(crate) app_update_state: AppUpdateState,
    /// 最近一次应用更新检查（启动/周期/聚焦共用，用于 12h 周期与聚焦节流）
    pub(crate) last_app_update_check: Option<Instant>,
    /// 后台静默检查在途，避免周期与聚焦并发
    app_update_bg_busy: bool,
    /// 自更新下载进度缓存 (done, total)：后台线程写全局快照，tick 对比后重绘
    app_update_progress: (u64, u64),
    /// 当前皮肤（已收敛为单一 Monolith 细线语言）
    pub(crate) skin: crate::theme::Skin,
    /// 自定义主题偏好（配色方案 / 自定义强调色 / 圆角 / 字号）
    pub(crate) theme_prefs: crate::theme::ThemePrefs,
    /// 自定义二维 HSV 色盘是否展开（默认收起只显示色块）
    pub(crate) picker_open: bool,
    /// 自定义二维 HSV 色盘状态 (h, s, v) 各 0.0..=1.0
    pub(crate) picker_hsv: (f32, f32, f32),
    /// 拖拽状态：0=无, 1=SV盘, 2=Hue条
    pub(crate) picker_drag: u8,
    /// 色盘屏幕坐标缓存
    pub(crate) picker_bounds: crate::color_wheel::PickerBounds,
    /// 标题栏游戏目标下拉选择菜单是否展开
    pub(crate) target_menu_open: bool,
    /// 切页动画的重播计数：每切一次 +1，动画 id 跟着变
    page_rev: u64,
    /// 字体预览（已安装字体喂给文本系统后渲染样例）
    pub(crate) font_preview: Option<FontPreview>,
    /// 截图钩子只触发一次
    demo_font_done: bool,
    demo_log_done: bool,
    /// 根视图焦点：快捷键靠它派发
    focus: gpui_kit::FocusHandle,
    wake: Arc<WakeSignal>,
    _subs: Vec<Subscription>,
    pub(crate) tasks: Vec<Task<()>>,
}

impl AppShell {
    #[cfg(feature = "swf")]
    fn ensure_swf(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::swf::Workspace> {
        let dir = self.configured_game_dir();
        if let Some(swf) = &self.swf {
            swf.update(cx, |view, cx| {
                view.enter();
                view.game_dir(dir, cx);
            });
            return swf.clone();
        }
        let swf = cx.new(|cx| crate::swf::Workspace::new(window, cx));
        swf.update(cx, |view, cx| {
            view.enter();
            view.game_dir(dir, cx);
        });
        self.swf = Some(swf.clone());
        swf
    }

    fn ensure_tools(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::pages::tools::ToolsPage> {
        if let Some(tools) = &self.tools {
            return tools.clone();
        }
        let host = cx.entity().downgrade();
        let game_dir = self.configured_game_dir();
        let tools = cx.new(|cx| crate::pages::tools::ToolsPage::new(host, game_dir, window, cx));
        self.tools = Some(tools.clone());
        tools
    }

    pub(super) fn ensure_mod_tools(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::pages::mod_tools::ModToolsPage> {
        if let Some(mt) = &self.mod_tools {
            return mt.clone();
        }
        let host = cx.entity().downgrade();
        let game_dir = self.configured_game_dir();
        let username = self.logged_in_username();
        let mt = cx.new(|cx| {
            crate::pages::mod_tools::ModToolsPage::new(host, game_dir, username, window, cx)
        });
        self.mod_tools = Some(mt.clone());
        mt
    }

    fn ensure_lang_parser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::pages::lang_parser::LangParserPage> {
        if let Some(lp) = &self.lang_parser {
            return lp.clone();
        }
        let host = cx.entity().downgrade();
        let game_dir = self.configured_game_dir();
        let lp = cx.new(|cx| {
            crate::pages::lang_parser::LangParserPage::new(host, game_dir, window, cx)
        });
        self.lang_parser = Some(lp.clone());
        lp
    }
    /// 后台任务统一入口：入队前先清掉已完成的，避免长会话里 `tasks` 无限增长。
    ///
    /// 为什么必须保留 `Task` 而不是 detached spawn：`Task` 的 Drop 语义是「取消」，
    /// 窗口关闭 / Entity 释放时这些后台工作要能一起停掉。所以只做「清理已完成的」，
    /// 不做「不再保存」。
    pub(crate) fn push_task(&mut self, task: Task<()>) {
        self.tasks.retain(|t| !t.is_ready());
        self.tasks.push(task);
    }

    pub fn new(service: Arc<Service>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cfg = service.config();
        let state = service.state();
        let targets = service.mod_targets();
        // 首启探测到多个游戏目录：先让用户选（只选一次，选中后落盘）
        let choose_open = service.startup_target_choice() && !targets.is_empty();
        let choose_sel = if choose_open {
            targets.first().map(|t| t.id.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        // 提权状态进程内不会变，启动时算一次，别放进渲染路径（每帧一次 OpenProcessToken）
        let elevated_init = service.is_elevated();
        let autostart_blocked = service.autostart_blocked_by_system();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(i18n::t("mods.searchPh")));
        let custom_live = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("settings.customLivePh"))
                .default_value(cfg.custom_live.clone())
        });
        let theme_prefs = crate::theme::load_prefs();
        let initial_accent_hex = crate::theme::parse_hex_color(&theme_prefs.custom_accent)
            .unwrap_or(0x6366F1);
        let custom_pts = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("settings.customPTSPh"))
                .default_value(cfg.custom_pts.clone())
        });
        let github_proxy_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(i18n::t("about.githubProxyPh"))
                .default_value(cfg.github_proxy.clone())
        });
        let gh_proxy_sub = cx.subscribe_in(&github_proxy_input, window, |this, _, event, _, cx| {
            if let InputEvent::PressEnter { secondary, .. } = event {
                if !*secondary {
                    this.save_github_proxy(cx);
                }
            }
        });
        let gate_path = cx.new(|cx| {
            InputState::new(window, cx).placeholder(i18n::t("gatemodal.pathPh"))
        });
        let sub = cx.subscribe_in(&search, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let catalog = crate::pages::catalog::CatalogState::new(window, cx);
        let feedback = crate::pages::feedback::FeedbackUiState::new(&cfg.backend_url, window, cx);
        let catalog_sub = cx.subscribe_in(&catalog.search, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        // 首启门手填路径：Enter 等同「使用此路径」；输入变化清掉无效提示
        let gate_sub = cx.subscribe_in(&gate_path, window, |this, _, event, window, cx| {
            match event {
                InputEvent::Change => {
                    this.gate.path_invalid = false;
                    cx.notify();
                }
                InputEvent::PressEnter { secondary, .. } if !*secondary => {
                    this.gate_use_path(window, cx);
                }
                _ => {}
            }
        });

        let wake = Arc::new(WakeSignal::new());
        service.set_wake_callback(wake.notifier());
        #[cfg(windows)]
        trovepal_core::tray::set_wake_callback(wake.notifier());

        let mut this = Self {
            service,
            #[cfg(feature = "swf")]
            swf: None,
            page: Page::Main,
            settings_tab: SettingsTab::General,
            state,
            cfg,
            targets,
            mods: Vec::new(),
            mods_loading: false,
            mods_reload_revision: 0,
            mods_toggle_revision: 0,
            mods_error: None,
            langs: Vec::new(),
            fonts: None,
            search,
            catalog,
            custom_live,
            custom_pts,
            github_proxy_input,
            busy: false,
            note: None,
            thumbs: HashMap::new(),
            thumb_loading: false,
            preview_cache: Arc::default(),
            preview_request: 0,
            row_text: HashMap::new(),
            chrome: ChromeViews::new(cx),
            mods_controls: ModControls::new(cx),
            mods_viewport: {
                let shell = cx.entity();
                cx.new(|cx| {
                    cx.observe(&shell, |_, _, cx| cx.notify()).detach();
                    ModViewport(shell.downgrade())
                })
            },
            mods_scroll: gpui_kit::base::VirtualListScrollHandle::new(),
            mods_item_sizes: std::rc::Rc::new(Vec::new()),
            mods_scroll_override: None,
            mods_conflicts_sizes_for: None,
            page_scroll: gpui_kit::ScrollHandle::default(),
            game_running: false,
            legacy: Vec::new(),
            legacy_early: Vec::new(),
            legacy_residue: None,
            migrate_busy: false,
            legacy_at: None,
            legacy_inflight: None,
            elevated: elevated_init,
            cfg_edit: None,
            cfg_field_resize: None,
            cfg_mgr_open: false,
            watch_target: String::new(),
            window_visible: window.visibility().is_visible(),
            mods_reload_at: None,
            toast_log: Vec::new(),
            log_open: false,
            diag_open: false,
            diag_full: String::new(),
            diag_ta: None,
            diag_line_count: 0,
            preview: None,
            pending_font: None,
            cfg_backups: Vec::new(),
            cfg_backups_for: None,
            quit_open: false,
            game_ask: None,
            game_run: None,
            confirm: None,
            info_ask: None,
            update_ask: None,
            update_notes_scroll: gpui_kit::ScrollHandle::default(),
            gate: GateState::default(),
            gate_path,
            choose_open,
            choose_sel,
            update_wait: None,
            toasts: Vec::new(),
            next_toast_id: 0,
            tray_hint_shown: false,
            tray_tip: String::new(),
            maximized: false,
            font_families: std::collections::HashMap::new(),
            legacy_busy: false,
            cache_usage: None,
            cache_usage_inflight: None,
            cache_clearing: false,
            mods_status: 0,
            mods_tag: String::new(),
            mods_author: String::new(),
            mods_conflict_only: false,
            mods_sort_name: true,
            mods_sort_desc: false,
            mods_view_target: None,
            mods_view_sig: 0,
            mods_rev: 0,
            mods_list_cache: std::rc::Rc::new(Vec::new()),
            // 用 MAX 而不是 0：首次渲染必须重算一次缓存
            mods_list_sig: u64::MAX,
            mods_view_grid: false,
            mods_expanded: None,
            mods_inspector_preview: None,
            mods_desc_scroll: gpui_kit::ScrollHandle::default(),
            mods_conflicts_open: None,
            mods_update: None,
            mods_update_only: false,
            mods_update_rev: 0,
            mods_update_sig: 0,
            mods_update_busy: false,
            mod_delete_ask: None,
            mod_conflict_ask: None,
            mod_toggle_busy: std::collections::HashSet::new(),
            saved_at: None,
            autostart_blocked,
            hosts_status: Default::default(),
            hosts_busy: false,
            hosts_last: None,
            launch_diag_busy: false,
            launch_diag_report: None,
            launch_etw_busy: false,
            launch_etw_stop_file: None,
            launch_etw_result: None,
            launch_etw_expanded: false,
            launch_etw_ta: None,
            launch_verify_busy: false,
            launch_verify_result: None,
            launch_driver_busy: false,
            launch_driver_backups: trovepal_core::launch_diag::list_backed_up_drivers(),
            launch_driver_reboot_notice: None,
            captcha_ui: CaptchaUi::Stopped,
            captcha_want_on: false,
            captcha_busy: false,
            captcha_action_at: None,
            captcha_cert_installed: false,
            captcha_residual: false,
            feedback,
            tools: None,
            lang_parser: None,
            mod_tools: None,
            ui_langs: Vec::new(),
            app_update: None,
            app_update_state: AppUpdateState::Idle,
            last_app_update_check: None,
            app_update_bg_busy: false,
            app_update_progress: (0, 0),
            skin: crate::theme::Skin::Refined,
            theme_prefs,
            picker_open: false,
            picker_hsv: crate::color_wheel::rgb_to_hsv(initial_accent_hex),
            picker_drag: 0,
            picker_bounds: crate::color_wheel::PickerBounds::default(),
            target_menu_open: false,
            page_rev: 0,
            font_preview: None,
            demo_font_done: false,
            demo_log_done: false,
            focus: cx.focus_handle(),
            wake,
            _subs: vec![sub, catalog_sub, gate_sub, gh_proxy_sub],
            tasks: Vec::new(),
        };

        // 调试/截图用：TROVEPAL_START=mods|catalog|settings|about 直接落在某个页面
        match std::env::var("TROVEPAL_START").unwrap_or_default().as_str() {
            "mods" => {
                this.page = Page::Mods;
                this.refresh_game_running_bg(cx);
                this.reload_mods(cx);
            }
            "catalog" => {
                this.page = Page::Catalog;
                this.ensure_catalog_loaded(cx);
            }
            "launch" => {
                this.page = Page::Launch;
            }
            "settings" => {
                this.page = Page::Settings;
                this.refresh_legacy_bg(cx, false);
            }
            "tools" => {
                this.page = Page::Tools;
                let _ = this.ensure_tools(window, cx);
            }
            "langparser" => {
                this.page = Page::LangParser;
                let _ = this.ensure_lang_parser(window, cx);
            }
            "modtools" => {
                this.page = Page::ModTools;
                let _ = this.ensure_mod_tools(window, cx);
            }
            #[cfg(feature = "swf")]
            "swf" => {
                if SWF_TOOL_LOCKED {
                    this.open_swf_coming_soon(cx);
                } else {
                    this.page = Page::Swf;
                    let workspace = this.ensure_swf(window, cx);
                    if let Some(path) = std::env::args_os().skip_while(|s| s != "--swf-file").nth(1) {
                        workspace.update(cx, |view, cx| view.open(path.into(), window, cx));
                    }
                }
            }
            "about" => this.page = Page::About,
            "feedback" => this.page = Page::Feedback,
            _ => {}
        }

        // 旧版安装探测在启动即拉一次(主页「旧版安装」横幅要用;有 TTL 与在途
        // 守护,重复调用廉价)。此前只在进设置页/动作后刷新,主页横幅永远空。
        this.refresh_legacy_bg(cx, false);

        // 截图/自测用：TROVEPAL_CONFLICT=<文件名> 直开该模组的冲突明细展开
        if let Ok(f) = std::env::var("TROVEPAL_CONFLICT") {
            if !f.is_empty() {
                this.mods_conflicts_open = Some(f);
            }
        }

        // 截图/自测用：TROVEPAL_DEMO=quit|confirm|gate|choose|update|game 直接打开对应弹窗
        match std::env::var("TROVEPAL_DEMO").unwrap_or_default().as_str() {
            "quit" => this.quit_open = true,
            "gate" => this.gate.open = true,
            "choose" => {
                this.choose_open = true;
                if this.choose_sel.is_empty() {
                    this.choose_sel = this.targets.first().map(|t| t.id.clone()).unwrap_or_default();
                }
            }
            "confirm" => this.confirm = Some(ConfirmAsk {
                title: i18n::t("main.fontDelete"),
                text: i18n::tf("main.fontDeleteConfirm", &["Harmonic Sans C".to_string()]),
                ok: i18n::t("common.delete"),
                danger: true,
                on_ok: Box::new(|_, _| {}),
            }),
            "update" => this.update_ask = Some(UpdateAsk {
                version: "1.2.2".to_string(),
                notes: "\
本版本重点修复了 XIGNCODE 启动自检漏报，新增冲突驱动一键备份禁用，并全面补齐启动诊断模块的双语支持。

## 新功能
- **冲突驱动一键禁用** 检测到可能与反作弊冲突的后台驱动时，可先自动导出 `.reg` 备份再停用禁用，随时支持一键恢复。
- **全量双语与语言透传** 启动自检、ETW 抓拍时间线、验证结果以及提权辅助进程均已接入中英文切换。
- **待重启生效持久提示** 当驱动不支持热停或恢复启动类型后，界面会常驻显示重启提醒，避免漏看气泡提示。

## 修复
- **驱动自检漏报** 修复 `sc query` 传入无效参数 `state= active`（退出码 87）导致始终提示“未检测到冲突驱动”的问题。
- **7023 事件日志解析** 将 `wevtutil` 输出切换为 XML 并优先读取 `param2`，彻底免疫多语言模板差异与字段误匹配。
- **抓拍结论准确性** 补全进程父子关系与退出码分析，避免仅因服务退出就误判启动失败原因。

## 升级提示
- **SWF 工具暂未开放** 1.2.2 版本暂将 SWF 工具入口锁定为“敬请期待”，将在完善后的后续版本正式开放。
"
                .to_string(),
                forced: false,
            }),
            "game" => this.game_run = Some(GameRunAsk {
                action: i18n::t("gamerun.actionLanguage"),
                closing: false,
                then: Box::new(|_, _| {}),
            }),
            _ => {}
        }

        // 首启门：一个目标都没探测到时不上假装正常，弹不可关的引导弹窗
        if this.targets.is_empty() {
            this.gate.open = true;
        }

        // 截图/自测用：TROVEPAL_OPEN_DIAG=1 直接打开错误日志查看器
        if std::env::var("TROVEPAL_OPEN_DIAG").as_deref() == Ok("1") {
            this.open_diag_log(window, cx);
        }

        // UI 预览用：TROVEPAL_DEMO_LAUNCH_DIAG=1 切到启动页并填入模拟的 0xE0191020 失败结论
        if std::env::var("TROVEPAL_DEMO_LAUNCH_DIAG").as_deref() == Ok("1") {
            this.page = Page::Launch;
            let action_start = i18n::t("launch.diag.timeline.actionStart");
            let action_exit = i18n::t("launch.diag.timeline.actionExit");
            let role_service = i18n::t("launch.diag.timeline.roleService");
            this.launch_etw_result = Some(trovepal_core::launch_diag::EtwCaptureResult {
                captured_at: "2026-12-27 22:55:00".to_string(),
                duration_secs: 10,
                stop_reason: i18n::t("launch.diag.etw.reasonQuietStop"),
                conclusion: i18n::tf(
                    "launch.diag.timeline.nonzeroExit",
                    &[
                        role_service.clone(),
                        "0xE0191020".to_string(),
                        i18n::t("launch.diag.timeline.gameNotStarted"),
                    ],
                ),
                status: trovepal_core::launch_diag::CaptureStatus::Abnormal,
                total_events: 1842,
                matched_events: 4,
                error: None,
                lines: vec![
                    format!("[22:54:51.120] {action_start} xldr_Trove_GL_loader_x64.exe"),
                    format!("[22:54:53.405] {action_start} xldr_trove_gl.exe ({role_service})"),
                    format!("[22:54:56.812] {action_exit} xldr_trove_gl.exe ({role_service})"),
                    format!("[22:55:00.198] {action_exit} xldr_Trove_GL_loader_x64.exe"),
                ],
            });
            let code_x6 = i18n::tf(
                "launch.diag.codeCount",
                &["0xE0191020 (3759738912)".to_string(), "6".to_string()],
            );
            this.launch_verify_result = Some(trovepal_core::launch_diag::VerifyConclusionResult {
                checked_at: "2026-12-27 22:55:12".to_string(),
                trove_can_start: true,
                trove_exit_info: i18n::t("launch.diag.verify.survived5s"),
                xldr_svc_exists: true,
                service_log_available: true,
                app_log_available: true,
                service_errors: vec!["0xE0191020 (3759738912)".to_string(); 6],
                app_crashes: Vec::new(),
                summary: i18n::tf(
                    "launch.diag.verify.summarySurvivedWithErrors",
                    &["6".to_string(), code_x6],
                ),
            });
            this.launch_etw_expanded = true;
            this.ensure_launch_etw_ta(window, cx);
            this.launch_diag_report = Some(trovepal_core::launch_diag::run(
                &this.service.game_dir().unwrap_or_default(),
            ));
            this.launch_driver_backups = trovepal_core::launch_diag::list_backed_up_drivers();
        }

        let new_t0 = std::time::Instant::now();
        let boot_log = std::env::var("TROVEPAL_BOOT_LOG").as_deref() == Ok("1");
        // 模组列表与缩略图按需加载：101 个 tmod 的扫描和解码不该挡在启动路径上
        this.reload_game_facts(cx);
        this.service.ensure_checked();
        this.service.start_auto_check();
        this.bind_shortcuts(window, cx);
        this.load_account_avatar(true, cx);
        // 关窗 = 收到托盘：拦下关闭，改为隐藏窗口
        let self_handle = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            let hide = self_handle
                .update(cx, |this, cx| {
                    this.hide_to_tray(cx);
                })
                .is_ok();
            !hide
        });
        if boot_log { eprintln!("[boot] AppShell::new tail: {:?}", new_t0.elapsed()); }
        trovepal_core::tray::install();
        // 静默的应用更新检查:打开即查(0~1.5s 抖动仅用于多客户端错峰),之后 12h ±10% 复查。
        // 检查是 background_executor 里的一次 ~2KB GET,与窗口打开并行、不占 UI 线程;
        // 旧值(启动等 30s)太迟——强制更新模式下用户会先正常用半分钟才被闸门挡住。
        this.push_task(cx.spawn(async move |this, cx| {
            let first = rand::random::<u64>() % 1_500;
            cx.background_executor()
                .timer(Duration::from_millis(first))
                .await;
            loop {
                let alive = this
                    .update(cx, |this, cx| {
                        let due = this.last_app_update_check.is_none_or(|t| {
                            t.elapsed()
                                >= APP_UPDATE_INTERVAL
                                    .mul_f64(0.9 + rand::random::<f64>() * 0.2)
                        });
                        if due
                            && !this.app_update_bg_busy
                            && !matches!(
                                this.app_update_state,
                                AppUpdateState::Checking | AppUpdateState::Installing
                            )
                        {
                            this.spawn_app_update_bg_check(cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(60)).await;
            }
        }));
        // 窗口重新激活时补一次（6h 节流）。托盘常驻但窗口不常开的用户
        // 不会因为 12h 周期没到而一直看不到新版本。
        let sub = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.maybe_check_app_update_on_focus(cx);
            }
        });
        this._subs.push(sub);
        this._subs.push(cx.observe_window_visibility(window, |this, visibility, window, cx| {
            this.window_visible = visibility.is_visible();
            if this.window_visible {
                this.service.resume_mods_watch();
                this.tick(window, cx);
                cx.notify();
            } else {
                this.service.suspend_mods_watch();
                this.reclaim_idle_memory();
            }
        }));
        this.start_clock(window, cx);
        this.refresh_launch_status_bg(cx);
        this
    }

    /// Ctrl+1..4 切页、Ctrl+T 切主题。焦点落在根视图上，没有焦点时按键不会派发。
    fn bind_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.bind_keys([
            gpui_kit::KeyBinding::new("ctrl-1", GoMain, Some("TrovePal")),
            gpui_kit::KeyBinding::new("ctrl-2", GoMods, Some("TrovePal")),
            gpui_kit::KeyBinding::new("ctrl-5", GoCatalog, Some("TrovePal")),
            gpui_kit::KeyBinding::new("ctrl-3", GoSettings, Some("TrovePal")),
            gpui_kit::KeyBinding::new("ctrl-4", GoAbout, Some("TrovePal")),
            gpui_kit::KeyBinding::new("ctrl-t", ToggleTheme, Some("TrovePal")),
            gpui_kit::KeyBinding::new("escape", CloseOverlay, Some("TrovePal")),
        ]);
        window.focus(&self.focus, cx);
    }
}

pub(crate) struct ModViewport(gpui_kit::WeakEntity<AppShell>);

impl Render for ModViewport {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(cx, |shell, cx| {
                shell.load_thumbs(cx);
                shell
                    .mods_list_panel(&shell.palette(), &cx.theme().clone(), cx)
                    .when(!shell.toasts.is_empty(), |panel| panel.size_full())
                    .into_any_element()
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

// 顶部可换行，不能用固定高度。布局尺寸、主题或业务状态变化后重新测量。
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ControlsSize {
    viewport: gpui_kit::Size<gpui_kit::Pixels>,
    scale: f32,
    rem: gpui_kit::Pixels,
    height: gpui_kit::Pixels,
}

impl ControlsSize {
    pub(crate) fn new(window: &Window, height: gpui_kit::Pixels) -> Self {
        Self {
            viewport: window.viewport_size(),
            scale: window.scale_factor(),
            rem: window.rem_size(),
            height,
        }
    }
}

pub(crate) type ControlsMeasurement = std::rc::Rc<std::cell::Cell<Option<ControlsSize>>>;

pub(crate) struct ModControls {
    shell: gpui_kit::WeakEntity<AppShell>,
    measured: ControlsMeasurement,
}

impl ModControls {
    fn new(cx: &mut Context<AppShell>) -> Entity<Self> {
        let shell = cx.entity();
        cx.new(|cx| {
            cx.observe(&shell, |this: &mut Self, _, cx| {
                this.measured.set(None);
                cx.notify();
            }).detach();
            Self { shell: shell.downgrade(), measured: Default::default() }
        })
    }

    pub(crate) fn element(&self, view: &Entity<Self>, window: &Window) -> gpui_kit::AnyElement {
        if let Some(size) = self.measured.get().filter(|s| {
            s.height > px(0.) && *s == ControlsSize::new(window, s.height)
        }) {
            return view.clone().cached(
                gpui_kit::StyleRefinement::default().w_full().flex_none().h(size.height),
            ).into_any_element();
        }
        view.clone().into_any_element()
    }
}

impl Render for ModControls {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shell
            .update(cx, |shell, cx| shell.mods_controls_content(window, cx, self.measured.clone()))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

struct ChromeViews {
    title: Entity<Chrome>,
    side: Entity<Chrome>,
    status: Entity<Chrome>,
}

struct Chrome {
    shell: gpui_kit::WeakEntity<AppShell>,
    draw: fn(&AppShell, &mut Context<AppShell>) -> gpui_kit::AnyElement,
}

impl ChromeViews {
    fn new(cx: &mut Context<AppShell>) -> Self {
        let shell = cx.entity();
        let mut view = |draw: fn(&AppShell, &mut Context<AppShell>) -> gpui_kit::AnyElement| {
            cx.new(|cx| {
                cx.observe(&shell, |_, _, cx| cx.notify()).detach();
                Chrome {
                    shell: shell.downgrade(),
                    draw,
                }
            })
        };
        Self {
            title: view(|s, cx| s.titlebar(cx).into_any_element()),
            side: view(|s, cx| s.sidebar(cx).into_any_element()),
            status: view(|s, cx| s.statusbar(cx).into_any_element()),
        }
    }
}

impl Render for Chrome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.shell
            .update(cx, |shell, cx| (self.draw)(shell, cx))
            .unwrap_or_else(|_| div().into_any_element())
    }
}

/// 通知动画由桌面层驱动。仅在通知显示时复用主视图，主视图及子控件的
/// notify、布局变化和窗口刷新仍由 GPUI 自动使缓存失效。
pub struct Desktop {
    shell: Entity<AppShell>,
}

impl Desktop {
    pub fn new(service: Arc<Service>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            shell: cx.new(|cx| AppShell::new(service, window, cx)),
        }
    }
}

impl Render for Desktop {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div().relative().size_full();
        let root = if self.shell.read(cx).toasts.is_empty() {
            root.child(self.shell.clone())
        } else {
            // 开关滑动时列表每帧失效。整页缓存失效会连带重建顶部和窗口装饰，
            // 模组页改为各区域独立缓存，通知淡入淡出时仍可复用静止的列表。
            let shell = self.shell.read(cx);
            let page = if shell.page == Page::Mods && !shell.targets.is_empty() {
                self.shell.clone().into_any_element()
            } else {
                self.shell.clone().cached(
                    gpui_kit::StyleRefinement::default().size_full(),
                ).into_any_element()
            };
            let toasts = self.shell.update(cx, |shell, cx| shell.overlay_toasts(cx));
            root.child(page).child(toasts)
        };
        // 文件拖入提示仍盖在通知上方。
        root.when(cx.has_active_drag(), |el| {
            el.child(
                self.shell
                    .update(cx, |shell, cx| shell.drag_overlay(window, cx)),
            )
        })
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        static FIRST_RENDER: std::sync::Once = std::sync::Once::new();
        FIRST_RENDER.call_once(|| {
            if std::env::var("TROVEPAL_BOOT_LOG").as_deref() == Ok("1") {
                eprintln!(
                    "[boot] first render start: {:?}",
                    crate::BOOT_T0.get().map(|t| t.elapsed()).unwrap_or_default()
                );
            }
        });
        self.maximized = window.is_maximized();
        // 允许模组页和 SWF 工具拖入文件：把「是否接受拖入」同步给平台层（vendor 补丁的
        // FILE_DROP_ALLOWED）。false 时系统光标显示禁止、松手不触发 Drop。
        // 在 render 里同步是因为切页必然经过重绘，不会漏；gate（首启引导）和
        // busy（导入进行中）期间同样拒收。
        gpui_platform_windows::FILE_DROP_ALLOWED.store(
            matches!(
                self.page,
                Page::Mods | Page::ModTools | Page::LangParser | Page::Swf
            ) && !self.gate.open
                && !self.busy,
            std::sync::atomic::Ordering::Relaxed,
        );
        // 筛选/搜索/排序/目标变化时把列表拉回顶部（只认内容签名，不打断用户滚动）
        self.maybe_reset_mods_scroll(cx);
        // 过滤+排序结果按签名缓存，避免每帧 clone 全部命中项（必须在 mods_panel 之前）
        self.refresh_mods_list(cx);
        if self.page == Page::Catalog {
            self.refresh_catalog_list(cx);
        }
        if self.page == Page::ModTools {
            let _ = self.ensure_mod_tools(window, cx);
        }
        if self.page == Page::Tools {
            let _ = self.ensure_tools(window, cx);
        }
        if self.page == Page::LangParser {
            let _ = self.ensure_lang_parser(window, cx);
        }
        #[cfg(feature = "swf")]
        if self.page == Page::Swf {
            let _ = self.ensure_swf(window, cx);
        }
        let theme = cx.theme().clone();
        let p_chrome = crate::theme::palette(self.skin, self.cfg.theme != "light");
        div()
            .relative()
            .size_full()
            .id("app-root")
            .track_focus(&self.focus)
            .key_context("TrovePal")
            .on_action(cx.listener(|this, _: &GoMain, _, cx| this.switch_page(Page::Main, cx)))
            .on_action(cx.listener(|this, _: &GoMods, _, cx| this.switch_page(Page::Mods, cx)))
            .on_action(cx.listener(|this, _: &GoCatalog, _, cx| {
                this.switch_page(Page::Catalog, cx)
            }))
            .on_action(cx.listener(|this, _: &GoSettings, _, cx| {
                this.switch_page(Page::Settings, cx)
            }))
            .on_action(cx.listener(|this, _: &GoAbout, _, cx| this.switch_page(Page::About, cx)))
            .on_action(cx.listener(|this, _: &ToggleTheme, _, cx| this.toggle_theme(cx)))
            // 窗口级监听：二维 HSV 取色器拖拽时鼠标离开色盘仍能丝滑锁定边界拖动
            .on_mouse_move(cx.listener(|this, ev: &gpui_kit::MouseMoveEvent, _, cx| {
                if this.picker_drag == 0 {
                    return;
                }
                if ev.pressed_button != Some(gpui_kit::MouseButton::Left) {
                    this.picker_drag = 0;
                    crate::theme::save_prefs(&this.theme_prefs);
                    this.saved_at = Some(Instant::now());
                    cx.notify();
                    return;
                }
                if this.picker_drag == 1 {
                    if let Some(b) = this.picker_bounds.sv.get() {
                        let (ns, nv) = crate::color_wheel::sv_from_point(b, ev.position.x, ev.position.y);
                        this.update_picker_hsv(this.picker_hsv.0, ns, nv, false, cx);
                    }
                } else if this.picker_drag == 2 {
                    if let Some(b) = this.picker_bounds.hue.get() {
                        let nh = crate::color_wheel::hue_from_point(b, ev.position.x);
                        this.update_picker_hsv(nh, this.picker_hsv.1, this.picker_hsv.2, false, cx);
                    }
                }
            }))
            .on_mouse_up(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.picker_drag != 0 {
                        this.picker_drag = 0;
                        crate::theme::save_prefs(&this.theme_prefs);
                        this.saved_at = Some(Instant::now());
                        cx.notify();
                    }
                }),
            )
            // Esc：按层级关闭最上层浮层（对齐 web 的分层关闭顺序）
            .on_action(cx.listener(|this, _: &CloseOverlay, _, cx| this.close_top_overlay(cx)))
            // 拖入高亮移至最上层 drag_overlay(见下):盖在内容之上,不再被列表首行图片盖住四角
            // 页面守卫是兜底：平台层的 FILE_DROP_ALLOWED 才是主闸（其他页面
            // DragEnter 就被拒收，走不到这里）。
            .on_drop(cx.listener(|this, paths: &ExternalPaths, #[allow(unused_variables)] window, cx| {
                #[cfg(feature = "swf")]
                if this.page == Page::Swf {
                    if let Some(path) = paths.paths().first() {
                        let swf = this.ensure_swf(window, cx);
                        swf.update(cx, |view, cx| view.open(path.clone(), window, cx));
                    }
                    return;
                }
                if this.page == Page::ModTools {
                    let mt = this.ensure_mod_tools(window, cx);
                    let game_dir = this.configured_game_dir();
                    let username = this.logged_in_username();
                    let dropped = paths.paths().to_vec();
                    mt.update(cx, |page, cx| {
                        page.mod_tools_handle_drop(
                            dropped,
                            game_dir.as_deref(),
                            username.as_deref(),
                            window,
                            cx,
                        )
                    });
                    return;
                }
                if this.page == Page::LangParser {
                    let lp = this.ensure_lang_parser(window, cx);
                    let dropped = paths.paths().to_vec();
                    lp.update(cx, |page, cx| page.lang_parser_handle_drop(dropped, window, cx));
                    return;
                }
                if this.page != Page::Mods {
                    return;
                }
                let list: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect();
                this.import_paths(list, cx);
            }))
            .child(crate::shared_ui::app_chrome(
                &p_chrome, theme.background, theme.foreground,
                self.chrome.title.clone().cached(
                    gpui_kit::StyleRefinement::default().w_full().flex_none()
                        .h(px(if p_chrome.is_prism() { 40. } else { 38. })),
                ),
                self.chrome.side.clone().cached(
                    gpui_kit::StyleRefinement::default().h_full().flex_none()
                        .w(px(if p_chrome.is_prism() { 212. } else { 224. })),
                ),
                self.content(window, cx),
                self.chrome.status.clone().cached(
                    gpui_kit::StyleRefinement::default().w_full().flex_none()
                        .h(px(if p_chrome.is_prism() { 32. } else { 28. })),
                ),
            ))
            .children(self.render_overlays(window, cx))
    }
}


#[cfg(test)]
mod toggle_tests {
    use super::chrome::thumb_range;
    use super::*;

    fn sample(name: &str, conflicts: &[&str]) -> core_mods::Mod {
        core_mods::Mod {
            file_name: name.into(),
            author: format!("author-{name}"),
            conflicts: conflicts.iter().map(|name| name.to_string()).collect(),
            enabled: true,
            file_path: String::new(),
            description: String::new(),
            date: String::new(),
            tags: Vec::new(),
            preview_path: String::new(),
            has_config: false,
            has_swf: false,
        }
    }

    #[test]
    fn thumbnail_window_follows_scroll_and_stays_within_filtered_list() {
        assert_eq!(thumb_range(0, 0., 1000), 0..12);
        assert_eq!(thumb_range(500, 400., 1000), 496..512);
        assert_eq!(thumb_range(997, 400., 1000), 993..1000);
        assert_eq!(thumb_range(500, 400., 0), 0..0);
        assert_eq!(thumb_range(500, 400., 2), 0..2);
    }

    #[test]
    fn toggle_only_copies_direct_conflict_authors_when_enabling() {
        let mods = [
            sample("a", &["b", "c"]),
            sample("b", &["a", "d"]),
            sample("c", &["a"]),
            sample("d", &["b"]),
        ];
        let known = toggle_metadata(&mods, "A", true);
        assert_eq!(known.len(), 3);
        assert_eq!(known[0].conflicts, ["b", "c"]);
        assert_eq!(known[1].author, "author-b");
        assert_eq!(known[2].author, "author-c");
        assert!(known[1].conflicts.is_empty());
        let known = toggle_metadata(&mods, "a", false);
        assert_eq!(known.len(), 1);
        assert!(known[0].conflicts.is_empty());
        assert!(toggle_metadata(&mods, "missing", true).is_empty());
    }

    #[test]
    fn config_snapshot_updates_conflicts_without_reordering_rows() {
        let mut mods = [sample("b", &["a"]), sample("a", &["b"]), sample("c", &[])];
        mods[1].enabled = false;
        let disabled = HashMap::from([
            ("b".into(), "author-b".into()),
            ("other".into(), String::new()),
        ]);
        assert!(sync_enabled(&mut mods, &disabled));
        assert!(!sync_enabled(&mut mods, &disabled));
        assert_eq!(mods[0].file_name, "b");
        assert!(!mods[0].enabled);
        assert!(mods[1].enabled && mods[2].enabled);
        assert_eq!(mods[1].conflicts, ["b"]);
        sync_enabled(&mut mods, &HashMap::new());
        assert!(mods.iter().all(|m| m.enabled));
    }
}
