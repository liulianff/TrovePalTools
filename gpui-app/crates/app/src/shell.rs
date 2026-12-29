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
use crate::prompts::{ConfirmAsk, GameAsk, GameRunAsk, GateState, Toast, UpdateAsk};
use trovepal_core::gamedir::ModTarget;
use trovepal_core::service::{Event, FontSnapshot, Service};
use trovepal_core::updater::{RunMode, State};
use trovepal_core::{config, game, i18n, modcatalog, mods as core_mods};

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
    /// 文件工具（TFA / 语言）状态
    pub(crate) tools: crate::pages::tools::ToolsUiState,
    /// 语言解析（直接浏览 TFA / binfab）状态
    pub(crate) lang_parser: crate::pages::lang_parser::LangParserUiState,
    /// 模组工具（打包 / 解包）状态
    pub(crate) mod_tools: crate::pages::mod_tools::ModToolsUiState,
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
    /// 应用更新提示
    pub(crate) update_ask: Option<UpdateAsk>,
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
        if let Some(swf) = &self.swf {
            return swf.clone();
        }
        let swf = cx.new(|cx| crate::swf::Workspace::new(window, cx));
        self.swf = Some(swf.clone());
        swf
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
        let tools = crate::pages::tools::ToolsUiState::new(window, cx);
        let lang_parser = crate::pages::lang_parser::LangParserUiState::new(window, cx);
        let mod_tools = crate::pages::mod_tools::ModToolsUiState::new(window, cx);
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
            update_ask: None,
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
            captcha_ui: CaptchaUi::Stopped,
            captcha_want_on: false,
            captcha_busy: false,
            captcha_action_at: None,
            captcha_cert_installed: false,
            captcha_residual: false,
            feedback,
            tools,
            lang_parser,
            mod_tools,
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
                this.ensure_tools_defaults(window, cx);
            }
            "langparser" => {
                this.page = Page::LangParser;
                this.ensure_lang_parser_defaults(window, cx);
            }
            "modtools" => {
                this.page = Page::ModTools;
                this.ensure_mod_tools_defaults(window, cx);
            }
            #[cfg(feature = "swf")]
            "swf" => {
                this.page = Page::Swf;
                let _ = this.ensure_swf(window, cx);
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
                version: "1.0.3".to_string(),
                notes: "1. 修复模组列表滚动时的帧抖动\n2. 新增字体预览\n3. 更新说明支持展开".to_string(),
                expand: false,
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
            this.launch_etw_result = Some(trovepal_core::launch_diag::EtwCaptureResult {
                captured_at: "2026-12-27 22:55:00".to_string(),
                duration_secs: 10,
                stop_reason: "检测到加载器/反作弊服务已退出，自动停止".to_string(),
                conclusion: r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe 服务以 0xE0191020（Event ID 7023）异常停止，退出后无法拉起游戏 Trove_x64.exe 程序，请验证该问题。".to_string(),
                total_events: 1842,
                matched_events: 4,
                error: None,
                lines: vec![
                    "[22:54:51.120] 启动 xldr_Trove_GL_loader_x64.exe".to_string(),
                    "[22:54:53.405] 启动 xldr_trove_gl.exe（系统服务）".to_string(),
                    "[22:54:56.812] 退出 xldr_trove_gl.exe（系统服务）".to_string(),
                    "[22:55:00.198] 退出 xldr_Trove_GL_loader_x64.exe".to_string(),
                ],
            });
            this.launch_verify_result = Some(trovepal_core::launch_diag::VerifyConclusionResult {
                checked_at: "2026-12-27 22:55:12".to_string(),
                trove_can_start: true,
                trove_exit_info: "成功存活超过 5 秒（已自动关闭测试进程）".to_string(),
                xldr_svc_exists: true,
                service_errors: vec!["0xE0191020 (3759738912)".to_string(); 6],
                app_crashes: Vec::new(),
                summary: "结论成立：Trove_x64.exe 本体可正常启动，而近 24 小时系统日志出现 6 次 xldr_trove_gl 服务报错（0xE0191020 (3759738912) ×6）。问题出在反作弊服务未能拉起游戏，建议将本报告提交给 Gamigo / Trove 客服排查。".to_string(),
            });
            this.launch_etw_expanded = true;
            this.ensure_launch_etw_ta(window, cx);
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

    /// Esc 分层关闭（对齐 web 关闭顺序：编辑器 → 管理器 → 冲突确认 → 删除确认 →
    /// 预览 → 确认框 → 更新提示 → 退出确认；首启门/字体选择为强制态不响应）。
    pub(crate) fn close_top_overlay(&mut self, cx: &mut Context<Self>) {
        if self.picker_open {
            self.picker_open = false;
            self.picker_drag = 0;
            cx.notify();
            return;
        }
        if self.target_menu_open {
            self.target_menu_open = false;
            cx.notify();
            return;
        }
        if self.catalog.downloads_open {
            self.catalog.downloads_open = false;
            cx.notify();
            return;
        }
        if self.mods_expanded.take().is_some() || self.catalog.expanded_id.take().is_some() {
            self.mods_inspector_preview = None;
            cx.notify();
            return;
        }
        if self.cfg_edit.take().is_some() {
            cx.notify();
            return;
        }
        if self.cfg_mgr_open {
            self.cfg_mgr_open = false;
            cx.notify();
            return;
        }
        let mut changed = false;
        if self.mod_conflict_ask.take().is_some()
            || self.mod_delete_ask.take().is_some()
            || self.preview.take().is_some()
            || self.confirm.take().is_some()
            || {
                // 强制更新弹窗不允许 Esc 关闭(不更新不能用)
                let forced = matches!(self.update_ask.as_ref(), Some(a) if a.forced);
                !forced && self.update_ask.take().is_some()
            }
        {
            changed = true;
        }
        if self.quit_open {
            self.quit_open = false;
            changed = true;
        }
        // 诊断日志查看器是最底层浮层：其它确认框开着时 Esc 先关它们。
        if self.diag_open {
            self.diag_open = false;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    /// 打开程序内「错误日志」查看器。
    pub(crate) fn open_diag_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_diag_log(window, cx);
        self.diag_open = true;
        cx.notify();
    }

    /// 重新读整个日志并重建只读文本（查看器里的「刷新」）。
    ///
    /// 用只读 `Textarea` 而不是 `TextView`：后者会把 450KB 全文同步排版，
    /// 打开日志会让窗口卡到「未响应」；输入控件走 rope/可视区排版，并且
    /// 只读模式官方保证「可聚焦、可选中、可复制」。
    pub(crate) fn refresh_diag_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diag_full = trovepal_core::diag::dump();
        self.diag_line_count = self.diag_full.lines().count();
        if self.diag_full.is_empty() {
            self.diag_ta = None;
        } else {
            let text = self.diag_full.clone();
            let theme = cx.theme().clone();
            let p = crate::theme::palette(
                crate::theme::active_skin(),
                theme.mode == gpui_kit::component::ThemeMode::Dark,
            );
            // 光标落到末行末尾：只读文本打开即停在最新一条错误处。
            let last_line = self.diag_full.lines().count().saturating_sub(1);
            let last_col = self
                .diag_full
                .lines()
                .last()
                .map(|l| l.chars().count())
                .unwrap_or(0);
            let state = cx.new(|cx| {
                let mut state =
                    gpui_kit::base::input::EditorState::new(window, cx).default_value(text);
                state.set_readonly(true, cx);
                state.set_soft_wrap(true, window, cx);
                // 自定义高亮器：按日志级别给整行着色（见文件末尾 LogHighlighter）。
                let colors = (p.bad, p.warn, p.ink2, p.ink3);
                state.set_highlighter_factory(
                    std::rc::Rc::new(move |lang: &str| {
                        if lang == LOG_LANG {
                            Some(
                                Box::new(LogHighlighter::new(
                                    colors.0, colors.1, colors.2, colors.3,
                                )) as Box<dyn gpui_kit::base::input::InputHighlighter>,
                            )
                        } else {
                            None
                        }
                    }),
                    cx,
                );
                state.set_highlighter(LOG_LANG, cx);
                state.set_cursor_position(
                    gpui_kit::base::input::Position::new(last_line as u32, last_col as u32),
                    window,
                    cx,
                );
                state
            });
            self.diag_ta = Some(state);
        }
        // 打开/刷新后把焦点交给只读文本：Ctrl+A 全选、Ctrl+C 复制选中内容都靠它。
        if let Some(ta) = &self.diag_ta {
            let handle = ta.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn open_preview(&mut self, file_name: String, cx: &mut Context<Self>) {
        if self.preview.as_ref().map(|p| p.name == file_name).unwrap_or(false) {
            return;
        }
        self.preview_request = self.preview_request.wrapping_add(1);
        let request = self.preview_request;
        let revision = self.mods_rev;
        let cache = Arc::clone(&self.preview_cache);
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let task = cx.spawn(async move |this, cx| {
            let name = file_name.clone();
            let scan_target = target.clone();
            let img = cx
                .background_executor()
                .spawn(async move {
                    let path = svc.mod_preview_path(&scan_target, &name).ok()?;
                    cache.load(&path, true)
                })
                .await;
            this.update(cx, |this, cx| {
                if request != this.preview_request || revision != this.mods_rev
                    || target != this.mods_effective_target()
                {
                    return;
                }
                if let Some((image, width, height)) = img {
                    this.preview = Some(PreviewImage {
                        name: file_name,
                        image,
                        width,
                        height,
                    });
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    pub(crate) fn load_inspector_preview(&mut self, file_name: String, cx: &mut Context<Self>) {
        if self
            .mods_inspector_preview
            .as_ref()
            .is_some_and(|(n, _)| n == &file_name)
        {
            return;
        }
        let cache = Arc::clone(&self.preview_cache);
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let revision = self.mods_rev;
        let name = file_name.clone();
        let task = cx.spawn(async move |this, cx| {
            let scan_target = target.clone();
            let img = cx
                .background_executor()
                .spawn(async move {
                    let path = svc.mod_preview_path(&scan_target, &name).ok()?;
                    cache.load(&path, true)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if revision != this.mods_rev
                    || target != this.mods_effective_target()
                    || this.mods_expanded.as_deref() != Some(file_name.as_str())
                {
                    return;
                }
                if let Some((image, _, _)) = img {
                    this.mods_inspector_preview = Some((file_name, image));
                    cx.notify();
                }
            });
        });
        self.push_task(task);
    }

    pub(crate) fn close_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_request = self.preview_request.wrapping_add(1);
        self.preview = None;
        cx.notify();
    }

    /// 语言包里有多份 ttf、无法自动匹配时，让用户挑一份。
    fn font_choice_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = self.pending_font.as_ref().expect("只在有待选字体时调用");
        let declared = c.declared.clone();
       let hint = i18n::tf("fontchoice.hint", std::slice::from_ref(&declared));
        let candidates: Vec<gpui_kit::AnyElement> = c
            .candidates
            .iter()
            .map(|f| {
                let file = f.file.clone();
                let label = if f.label.is_empty() {
                    f.file.clone()
                } else {
                    format!("{}  ({})", f.label, f.file)
                };
                Button::new(format!("fontpick-{}", f.file))
                    .w_full()
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let name = file.clone();
                        this.pending_font = None;
                        this.spawn_action(cx, move |svc| {
                            svc.resolve_font_choice(&name)?;
                            Ok(i18n::t("toast.fontChoiceSaved"))
                        });
                    }))
                    .into_any_element()
            })
            .collect();

        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme.background.opacity(0.94))
            .occlude() // 模态:阻断下层命中(与 overlay::scrim 同理)
            .child(
                v_flex()
                    .w(px(520.))
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child(i18n::t("fontchoice.title")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(hint),
                    )
                    .children(candidates)
                    .child(
                        Button::new("fontpick-cancel")
                            .ghost()
                            .label(i18n::t("common.cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_font = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    fn preview_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let p = self.preview.as_ref().expect("只在有预览时调用");
        let (name, image, w, h) = (p.name.clone(), p.image.clone(), p.width, p.height);
        let scrim = theme.background.opacity(0.94);
        div()
            .absolute()
            .top(px(0.))
            .left(px(0.))
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(scrim)
            .occlude() // 灯箱:阻断下层命中,自身 on_click(点外关闭)不受影响
            .id("preview-scrim")
            .on_click(cx.listener(|this, _, _, cx| this.close_preview(cx)))
            .child(
                v_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .w(px(w))
                            .h(px(h))
                            .rounded_lg()
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border)
                            .child(gpui_kit::img(image).size_full()),
                    )
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(name),
                            )
                            .child(
                                Button::new("preview-close")
                                    .xsmall()
                                    .outline()
                                    .label(i18n::t("common.close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.close_preview(cx))),
                            ),
                    ),
            )
    }

    /// 更新提示里点「立即更新」：直接进入安装阶段（清单已经拿到）。
    /// 强制模式不关弹窗:安装期间保持遮罩(下载完自动重启)。
    pub(crate) fn accept_app_update(&mut self, cx: &mut Context<Self>) {
        let forced = matches!(self.update_ask.as_ref(), Some(a) if a.forced);
        if !forced {
            self.update_ask = None;
        }
        self.install_app_update(cx);
    }

    /// 后台静默检查应用更新：不弹 toast，只在托盘隐藏且有更新时发气泡。
    fn spawn_app_update_bg_check(&mut self, cx: &mut Context<Self>) {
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
    fn maybe_check_app_update_on_focus(&mut self, cx: &mut Context<Self>) {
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

    pub(crate) fn active_target(&self) -> String {
        if !self.cfg.active_target.is_empty() {
            return self.cfg.active_target.clone();
        }
        self.targets.first().map(|t| t.id.clone()).unwrap_or_default()
    }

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

    fn start_clock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        self.handle_tray_events(cx);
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
            trovepal_core::tray::show_main_window();
            self.switch_page(Page::Feedback, cx);
            self.complete_desktop_auth_callback(auth_cb, window, cx);
            dirty = true;
        }
        // 第二个实例的转交：显示窗口并跳到它要的页面
        if let Some(target) = trovepal_core::nav::take_pending() {
            trovepal_core::tray::show_main_window();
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

    /// 托盘菜单与点击：显示窗口、跳设置页、检查更新、退出、气泡跳页。
    fn handle_tray_events(&mut self, cx: &mut Context<Self>) {
        let events = trovepal_core::tray::drain();
        if events.is_empty() {
            return;
        }
        for ev in events {
            match ev {
                trovepal_core::tray::TrayEvent::Show => {
                    trovepal_core::tray::show_main_window();
                    self.service.resume_mods_watch();
                }
                trovepal_core::tray::TrayEvent::ShowSettings => {
                    trovepal_core::tray::show_main_window();
                    self.service.resume_mods_watch();
                    self.switch_page(Page::Settings, cx);
                }
                trovepal_core::tray::TrayEvent::CheckUpdate => {
                    trovepal_core::tray::show_main_window();
                    self.service.resume_mods_watch();
                    // 过去在 UI 线程同步 check_now(网络请求),慢网/失败冻整窗
                    self.check_now_bg(cx);
                    self.push_toast(i18n::t("main.checkBtn"), crate::overlay::Tone::Info, cx);
                }
                trovepal_core::tray::TrayEvent::BalloonClick(kind) => {
                    trovepal_core::tray::show_main_window();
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

    // ---------- 数据装载 ----------

    pub(crate) fn reload_mods(&mut self, cx: &mut Context<Self>) {
        self.mods_reload_revision = self.mods_reload_revision.wrapping_add(1);
        let revision = self.mods_reload_revision;
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.mods.clear();
            self.thumbs.clear();
            self.row_text.clear();
            self.mods_rev = self.mods_rev.wrapping_add(1);
            return;
        }
        // 合并进行中的刷新请求，当前扫描返回后只补跑最新一次。
        if self.mods_loading {
            return;
        }
        let svc = Arc::clone(&self.service);
        let scan_target = target.clone();
        self.mods_loading = true;
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.list_mods(&scan_target) })
                .await;
            this.update(cx, |this, cx| {
                this.mods_loading = false;
                if revision != this.mods_reload_revision || target != this.mods_effective_target() {
                    if !this.mods_effective_target().is_empty() {
                        this.reload_mods(cx);
                    }
                    cx.notify();
                    return;
                }
                match res {
                    Ok(list) => {
                        this.mods = list;
                        this.mods_rev = this.mods_rev.wrapping_add(1);
                        this.mods_error = None;
                        this.thumbs.clear();
                        this.row_text.clear();
                        // 模组页在版:行内「有更新」提示随最新列表重算
                        this.refresh_mods_update(cx);
                        // 目录页在版:本地集合变了(删除/导入),安装态重算——
                        // mods_rev 已自增,签名必然不符,消灭「先算后增」的竞态窗口
                        if this.page == Page::Catalog {
                            this.refresh_catalog_installed(cx);
                        }
                        // 调试钩子：TROVEPAL_SCROLL=<逻辑像素> 直接把列表滚到该偏移。
                        // 合成输入（mouse_event / PostMessage）不会被 GPUI 接受，
                        // 滚动/点击类 UI 验证只能靠这个钩子驱动。
                        if let Ok(px_str) = std::env::var("TROVEPAL_SCROLL") {
                            if let Ok(off) = px_str.parse::<f32>() {
                                this.mods_scroll_override = Some(gpui_kit::px(off.max(0.)));
                            }
                        }
                        // 调试钩子：TROVEPAL_FILTER=all|on|off|update 设置筛选
                        if let Ok(v) = std::env::var("TROVEPAL_FILTER") {
                            match v.as_str() {
                                "on" => this.mods_status = 1,
                                "off" => this.mods_status = 2,
                                "update" => this.mods_update_only = true,
                                _ => this.mods_status = 0,
                            }
                        }
                    }
                    Err(e) => {
                        this.mods.clear();
                        this.thumbs.clear();
                        this.row_text.clear();
                        this.mods_rev = this.mods_rev.wrapping_add(1);
                        this.mods_error = Some(e);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(crate) fn reload_game_facts(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let facts = cx
                .background_executor()
                .spawn(async move {
                    let langs = svc.languages().unwrap_or_default();
                    let fonts = svc.fonts().ok();
                    (langs, fonts)
                })
                .await;
            this.update(cx, |this, cx| {
                this.langs = facts.0;
                this.fonts = facts.1;
                this.register_glyph_families(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 把字体库里的 ttf 注册进文本系统，记下 file→family，供字形方块渲染
    /// （对齐 mygo 的 `fontGlyph`：已下载字体用其自身渲染首字）。
    ///
    /// 读盘+ttf 解析（CJK 字体数 MB~20MB）在后台做，`add_fonts` 必须 UI 线程。
    /// 全部字体并发读取解析后**一次回 UI 线程批量注册 + 单次 notify**——过去
    /// 每个字体各回一次 update + notify,15 个字体 = 15 次全树重绘。保持逐个
    /// `add_fonts`(而非整批一次):个别坏字体只影响自己,不拖垮整批。
    pub(crate) fn register_glyph_families(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.fonts.clone() else {
            return;
        };
        let pending: Vec<String> = snapshot
            .local
            .iter()
            .filter(|f| !f.file.is_empty() && !self.font_families.contains_key(&f.file))
            .map(|f| f.file.clone())
            .collect();
        if pending.is_empty() {
            return;
        }
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let tasks: Vec<_> = pending
                .into_iter()
                .map(|file| {
                    let svc = Arc::clone(&svc);
                    cx.background_executor().spawn(async move {
                        svc.font_bytes(&file).and_then(|bytes| {
                            let family =
                                trovepal_core::game_ttfname::family_name_from_bytes(&bytes);
                            if family.is_empty() {
                                Err("该字体没有可用的族名".to_string())
                            } else {
                                Ok((file, bytes, family))
                            }
                        })
                    })
                })
                .collect();
            let mut ok = Vec::new();
            for task in tasks {
                if let Ok(found) = task.await {
                    ok.push(found);
                }
            }
            this.update(cx, |this, cx| {
                let mut any = false;
                for (file, bytes, family) in ok {
                    if this.font_families.contains_key(&file) {
                        continue;
                    }
                    if cx
                        .text_system()
                        .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                        .is_ok()
                    {
                        this.font_families.insert(file, family);
                        any = true;
                    }
                }
                if any {
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// 切换游戏显示语言（语言列行点击，已在游戏关闭门内）。
    pub(crate) fn switch_language(&mut self, name: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let name_for_msg = name.clone();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.set_language(&name) })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.push_toast(
                            i18n::tf("main.langSwitchOk", &[name_for_msg]),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                        this.reload_game_facts(cx);
                        let tip = format!(
                            "{} - {}",
                            trovepal_core::service::APP_NAME,
                            this.state.display_text()
                        );
                        trovepal_core::tray::set_tooltip(&tip);
                    }
                    Err(e) => this.push_toast(e, crate::overlay::Tone::Danger, cx),
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 安装目标分段控件的选择：落盘 + toast + 重检查（mygo selectActiveTarget）。
    pub(crate) fn select_active_target(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let busy = self.busy
            || matches!(self.state.phase.as_str(), "downloading" | "installing");
        if busy || id == self.active_target() {
            return;
        }
        let mut cfg = self.cfg.clone();
        cfg.active_target = id.to_string();
        let label = trovepal_core::gamedir::target_label_id(id);
        if let Err(e) = self.service.save_config(cfg) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
            return;
        }
        self.reload_config();
        self.state = self.service.state();
    self.push_toast(
        i18n::tf("main.targetSwitched", &[label]),
        crate::overlay::Tone::Info,
        cx,
    );
    // 过去在 UI 线程同步 check_now(网络请求),慢网/失败冻整窗
    self.check_now_bg(cx);
    self.reload_game_facts(cx);
    cx.notify();
}

    pub(crate) fn reload_config(&mut self) {
        self.cfg = self.service.config();
        self.targets = self.service.mod_targets();
    }

    // ---------- 操作 ----------

    fn reclaim_idle_memory(&mut self) {
        trovepal_core::modcatalog::clear_parsed_catalog_cache();
        self.preview_cache.clear();
        self.catalog
            .trim_idle_caches(self.page == Page::Catalog, self.preview.is_some());
    }

    #[cfg(feature = "swf")]
    pub(crate) fn open_mod_swf(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        match self.service.mod_preview_path(&self.mods_effective_target(), name) {
            Ok(path) => {
                self.switch_page(Page::Swf, cx);
                let swf = self.ensure_swf(window, cx);
                swf.update(cx, |view, cx| view.open(path, window, cx));
            }
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
    }

    /// 从模组管理一键跳转到「模组工具 → 模组解析 / 解包」并立即解析该 `.tmod`。
    pub(crate) fn open_mod_inspect(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.service.mod_preview_path(&self.mods_effective_target(), name) {
            Ok(path) => self.open_mod_inspect_path(path, window, cx),
            Err(e) => self.push_toast(e, crate::overlay::Tone::Danger, cx),
        }
    }

    pub(crate) fn switch_page(&mut self, page: Page, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        if self.page == Page::Mods && page != Page::Mods {
            self.mods_leave();
        }
        if self.page == Page::Catalog && page != Page::Catalog {
            trovepal_core::modcatalog::clear_parsed_catalog_cache();
            self.catalog.trim_idle_caches(true, self.preview.is_some());
        }
        self.page = page;
        self.page_rev = self.page_rev.wrapping_add(1);
        self.mod_delete_ask = None;
        self.mod_conflict_ask = None;
        match page {
            Page::Mods => {
                // 进程快照(18ms)放后台：切页不再冻 UI，运行态晚一帧到位
                self.refresh_game_running_bg(cx);
                self.reload_mods(cx);
            }
            Page::Catalog => self.ensure_catalog_loaded(cx),
            Page::Launch => {
                self.refresh_launch_status_bg(cx);
                let _ = self.captcha_tick(cx);
                self.refresh_game_running_bg(cx);
            }
            Page::Settings => {
                // 注册表全量枚举(150ms)放后台 + 15s TTL：原来这一下会把界面冻住
                self.refresh_legacy_bg(cx, false);
                if self.settings_tab == SettingsTab::Data {
                    self.refresh_cache_usage_bg(cx);
                }
                self.ui_langs = trovepal_core::i18n::langs();
            }
            Page::Main => {}
            _ => {}
        }
        cx.notify();
    }

    /// 检查更新 / 下载更新共用一个忙标记，避免重复提交。
    /// 主页「下载更新 vX」：先过游戏运行确认门再安装（mygo downloadNow）。
    pub(crate) fn run_update_download(&mut self, cx: &mut Context<Self>) {
        let v = self.state.latest_version.clone();

        // 存在 Inno 旧汉化安装:先提示卸载(旧安装器的卸载流程会删语言文件,
        // 不先清理可能冲突;确认框给出「仍要更新」与「卸载旧版」两条路)。
        if !self.legacy.is_empty() && !self.legacy_busy {
            let first = self.legacy[0].id.clone();
            let v2 = v.clone();
            self.confirm = Some(ConfirmAsk {
                title: crate::pages::t_or("settings.legacyTitle", "检测到旧版安装"),
                text: i18n::tf(
                    "toast.updateLegacyWarn",
                    &[v2, self.legacy.len().to_string()],
                ),
                ok: crate::pages::t_or("settings.legacyUninstall", "卸载旧版"),
                danger: true,
                on_ok: Box::new(move |this, cx| {
                    let id = first.clone();
                    this.spawn_action(cx, move |svc| {
                        let res = svc.uninstall_legacy_iss(&id)?;
                        Ok(if res.fallback {
                            i18n::t("toast.legacyResidueCleared")
                        } else if res.version.trim().is_empty() {
                            i18n::t("toast.legacyUninstalled")
                        } else {
                            i18n::tf("toast.legacyUninstalledVersion", &[res.version])
                        })
                    });
                }),
            });
            cx.notify();
            return;
        }

        self.ask_game_for_update(
            v,
            Box::new(|this, cx| this.run_update(RunMode::Install, cx)),
            cx,
        );
    }

    /// 主页「重新检查汉化」。
    pub(crate) fn run_update_check(&mut self, cx: &mut Context<Self>) {
        self.run_update(RunMode::Check, cx);
    }

    pub(crate) fn run_update(&mut self, mode: RunMode, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { svc.run_once(mode) })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.state = this.service.state();
                this.pending_font = this.service.pending_font_choice();
                // 对齐 mygo handleOutcome：`detail` 是诊断串（"error: ..." /
                // "up-to-date: ..."），不能一律当成功提示弹绿。error 用红色，
                // uptodate/installed 用绿色，其余走本地化状态文本；没有状态
                // 文本才退回 detail。
                let kind = outcome.kind.as_str();
                let tone = match kind {
                    "error" => crate::overlay::Tone::Danger,
                    "uptodate" | "installed" => crate::overlay::Tone::Success,
                    _ => crate::overlay::Tone::Info,
                };
                let text = match kind {
                    "uptodate" => trovepal_core::i18n::tf(
                        "toast.checkUptodate",
                        std::slice::from_ref(&this.state.current_version),
                    ),
                    "busy" => outcome.detail.clone(),
                    _ => {
                        let localized = this.state.display_text();
                        if localized.is_empty() {
                            outcome.detail.clone()
                        } else {
                            localized
                        }
                    }
                };
                if !text.is_empty() {
                    this.push_toast(text, tone, cx);
                }
                this.reload_game_facts(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 拖入的 .tmod / .cfg / 压缩包 → 模组导入；.ttf/.otf/.ttc → 字体导入。
    pub(crate) fn import_paths(&mut self, paths: Vec<String>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        // 拖入/导入进「当前查看目标」,与模组页页签一致
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.push_toast(i18n::t("mods.noTarget1"), crate::overlay::Tone::Warn, cx);
            cx.notify();
            return;
        }
        let svc = Arc::clone(&self.service);
        let total = paths.len();
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut ok = 0usize;
                    let mut fonts = 0usize;
                    let mut last_err = String::new();
                    for p in &paths {
                        let lower = p.to_lowercase();
                        let is_font = lower.ends_with(".ttf")
                            || lower.ends_with(".otf")
                            || lower.ends_with(".ttc");
                        let res = if is_font {
                            svc.import_font_path(p).map(|_| fonts += 1)
                        } else {
                            svc.import_tmod_path(&target, p).map(|_| ok += 1)
                        };
                        if let Err(e) = res {
                            last_err = e;
                        }
                    }
                    (ok, fonts, last_err)
                })
                .await;
            this.update(cx, |this, cx| {
                let (ok, fonts, err) = res;
                let done = ok + fonts;
                let msg = if done == total {
                    if fonts == total {
                        i18n::tf("main.importFontOk", &[fonts.to_string()])
                    } else {
                        i18n::tf("main.importOk", &[ok.to_string()])
                    }
                } else if done == 0 {
                    format!("{}: {err}", i18n::t("main.importCancel"))
                } else {
                    i18n::tf("main.importOk", &[done.to_string()])
                };
                let tone = if done == total {
                    crate::overlay::Tone::Success
                } else {
                    crate::overlay::Tone::Warn
                };
                this.push_toast(msg, tone, cx);
                this.reload_mods(cx);
                this.refresh_game_running_bg(cx);
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 模组页「导入」按钮：系统文件对话框（模态阻塞，必须放后台任务）。
    pub(crate) fn import_via_dialog(&mut self, cx: &mut Context<Self>) {
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.push_toast(i18n::t("mods.noTarget1"), crate::overlay::Tone::Warn, cx);
            cx.notify();
            return;
        }
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.import_tmod_dialog(&target) })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(Some(r)) => {
                        let done = r.imported.len() + r.cfg_imported.len();
                        if done > 0 {
                            this.push_toast(
                                i18n::tf("toast.importOkN", &[done.to_string()]),
                                crate::overlay::Tone::Success,
                                cx,
                            );
                            if !r.cfg_backed_up.is_empty() {
                                this.push_toast(
                                    i18n::tf(
                                        "toast.importCfgBackedUp",
                                        &[r.cfg_backed_up.len().to_string()],
                                    ),
                                    crate::overlay::Tone::Info,
                                    cx,
                                );
                            }
                            this.push_toast(
                                i18n::t("toast.modsRestartHint"),
                                crate::overlay::Tone::Info,
                                cx,
                            );
                        } else {
                            let msg = r.errors.first().cloned().unwrap_or_default();
                            this.note =
                                Some(format!("{}: {msg}", i18n::t("main.importCancel")).into());
                        }
                        this.reload_mods(cx);
                    }
                    Ok(None) => {} // 用户取消：不打扰
                    Err(e) => {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }
                this.refresh_game_running_bg(cx);
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 字体列「导入」按钮：系统文件对话框（模态阻塞，必须放后台任务）。
    pub(crate) fn import_font_via_dialog(&mut self, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.import_font_dialog() })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(Some(_)) => {
                        // 对齐 mygo importFont：成功用通用「导入成功」，取消按错误提示
                        this.push_toast(
                            i18n::t("main.importOk"),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Ok(None) => {
                        this.push_toast(
                            i18n::t("main.importCancel"),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                    }
                    Err(e) => {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 展开某行时读它的配置备份列表。
    pub(crate) fn load_backups(&mut self, file: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        self.cfg_backups_for = Some(file.clone());
        let task = cx.spawn(async move |this, cx| {
            let f = file.clone();
            let list = cx
                .background_executor()
                .spawn(async move { svc.list_mod_cfg_backups(&target, &f).unwrap_or_default() })
                .await;
            this.update(cx, |this, cx| {
                if this.cfg_backups_for.as_deref() == Some(file.as_str()) {
                    this.cfg_backups = list;
                    cx.notify();
                }
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 编辑器内「立即备份」：cfg 是小文件，同步拷贝即可（与 open_mod_config 同哲学）。
    pub(crate) fn backup_cfg_now(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.cfg_edit.as_ref() else { return };
        let file = edit.file.clone();
        let target = edit.target.clone();
        match self.service.backup_mod_config(&target, &file) {
            Ok(_) => {
                self.push_toast(
                    i18n::t("modcfg.backupDone"),
                    crate::overlay::Tone::Success,
                    cx,
                );
                self.load_backups(file, cx);
            }
            Err(e) => self.push_toast(
                i18n::tf("modcfg.backupFailed", &[e]),
                crate::overlay::Tone::Danger,
                cx,
            ),
        }
    }

    /// 编辑器内「恢复」：还原后重开编辑器载入新内容，并保持备份区展开。
    pub(crate) fn restore_cfg_in_editor(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.cfg_edit.as_ref() else { return };
        let file = edit.file.clone();
        let target = edit.target.clone();
        if let Err(e) = self.service.restore_mod_cfg_backup(&target, &file, &id) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
            return;
        }
        self.push_toast(
            i18n::t("modcfg.restored"),
            crate::overlay::Tone::Success,
            cx,
        );
        let keep_backups_open = self.cfg_edit.as_ref().map(|e| e.backups_open).unwrap_or(true);
        self.open_mod_config(file.clone(), window, cx);
        if let Some(e) = self.cfg_edit.as_mut() {
            e.backups_open = keep_backups_open;
        }
        self.load_backups(file, cx);
    }

    /// 编辑器内「删除备份」。
    pub(crate) fn delete_cfg_backup_in_editor(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(edit) = self.cfg_edit.as_ref() else { return };
        let file = edit.file.clone();
        let target = edit.target.clone();
        if let Err(e) = self.service.delete_mod_cfg_backup(&target, &file, &id) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
            return;
        }
        self.push_toast(
            i18n::t("modcfg.backupDeleted"),
            crate::overlay::Tone::Success,
            cx,
        );
        self.load_backups(file, cx);
    }

    pub(crate) fn delete_empty_language(&mut self, name: String, cx: &mut Context<Self>) {
        self.spawn_action(cx, move |svc| {
            svc.delete_empty_language(&name)?;
            Ok(i18n::tf("main.langDeleteOk", std::slice::from_ref(&name)))
        });
    }

    /// 更新等待弹窗的「取消」：通知更新器放弃本次安装（对齐 CancelGameWait）。
    pub(crate) fn game_wait_cancel(&mut self, cx: &mut Context<Self>) {
        self.update_wait = None;
        self.service.cancel_update();
        self.state = self.service.state();
        self.push_toast(i18n::t("common.cancel"), crate::overlay::Tone::Info, cx);
        cx.notify();
    }

    /// 更新等待弹窗的「关闭 Trove 并继续」：杀游戏后放行更新器闸门。
    pub(crate) fn game_wait_confirm(&mut self, cx: &mut Context<Self>) {
        if let Some(w) = self.update_wait.as_mut() {
            w.closing = true;
        }
        cx.notify();
        if !self.service.close_game() {
            self.update_wait = None;
            self.push_toast(
                i18n::t("toast.closeGameFail"),
                crate::overlay::Tone::Danger,
                cx,
            );
            return;
        }
        self.game_running = false;
        self.update_wait = None;
        self.service.confirm_game_closed();
        cx.notify();
    }

    /// 切皮肤（已收敛为单一 Monolith 语言，保留接口兼容）。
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
    fn overlay_target_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let mut menu = v_flex()
            .id("target-menu-panel")
            .occlude()
            .absolute()
            .top(px(40.))
            .left(px(206.))
            .w(px(290.))
            .p(px(5.))
            .gap(px(2.))
            .rounded(p.radius())
            .border_1()
            .border_color(p.line2)
            .bg(p.panel)
            .shadow_lg()
            .child(
                div()
                    .px(px(8.))
                    .pt(px(4.))
                    .pb(px(3.))
                    .text_size(px(11.))
                    .font_weight(crate::widgets::W600)
                    .text_color(p.ink3)
                    .child(i18n::t("titlebar.selectTarget")),
            );
        for t in &self.targets {
            let active = t.id == self.cfg.active_target;
            let label = trovepal_core::gamedir::target_label_id(&t.id);
            let dir = t.dir.clone();
            let id_static: &'static str = match t.id.as_str() {
                "SteamLive" => "SteamLive",
                "SteamPTS" => "SteamPTS",
                "GlyphLive" => "GlyphLive",
                "GlyphPTS" => "GlyphPTS",
                "CustomLive" => "CustomLive",
                "CustomPTS" => "CustomPTS",
                _ => continue,
            };
            menu = menu.child(
                h_flex()
                    .id(SharedString::from(format!("target-opt-{id_static}")))
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(7.))
                    .rounded(p.radius_sm())
                    .cursor_pointer()
                    .when(active, |el| el.bg(p.accent_soft))
                    .when(!active, |el| el.hover(move |s| s.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.target_menu_open = false;
                        if this.cfg.active_target != id_static {
                            this.select_active_target(id_static, cx);
                        } else {
                            cx.notify();
                        }
                    }))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(if active {
                                        crate::widgets::W600
                                    } else {
                                        crate::widgets::W400
                                    })
                                    .text_color(if active { p.ink } else { p.ink2 })
                                    .child(label),
                            )
                            .when(!dir.is_empty(), |el| {
                                el.child(
                                    div()
                                        .font_family(crate::widgets::MONO_FONT)
                                        .text_size(px(10.5))
                                        .text_color(p.ink3)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(dir),
                                )
                            }),
                    )
                    .when(active, |el| {
                        el.child(
                            crate::widgets::icon("check", true, 13.)
                                .text_color(p.accent_text),
                        )
                    }),
            );
        }

        div()
            .id("target-menu-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.target_menu_open = false;
                    cx.notify();
                }),
            )
            .child(menu)
    }

    /// 标题栏游戏目标循环切换（保留备用）。
    #[allow(dead_code)]
    pub(crate) fn cycle_active_target(&mut self, cx: &mut Context<Self>) {
        if self.targets.len() < 2 {
            return;
        }
        let cur = self
            .targets
            .iter()
            .position(|t| t.id == self.cfg.active_target)
            .unwrap_or(0);
        let next_id: &'static str = match self.targets[(cur + 1) % self.targets.len()].id.as_str() {
            "SteamLive" => "SteamLive",
            "SteamPTS" => "SteamPTS",
            "GlyphLive" => "GlyphLive",
            "GlyphPTS" => "GlyphPTS",
            "CustomLive" => "CustomLive",
            "CustomPTS" => "CustomPTS",
            _ => return,
        };
        self.select_active_target(next_id, cx);
    }

    /// 旧版横幅的「卸载旧版」：危险确认后卸载并刷新（mygo askUninstallLegacy）。
    /// 卸载器丢失的条目改走「清除记录」语义（非危险、不跑卸载器、languages 保留）。
    pub(crate) fn ask_uninstall_legacy(&mut self, id: String, cx: &mut Context<Self>) {
        let found = self.legacy.iter().find(|i| i.id == id);
        let (title, text, ok, danger) = if found.map(|i| i.uninstaller_missing) == Some(true) {
            let name = found.map(|i| i.display_name.clone()).unwrap_or_default();
            (
                crate::pages::t_or("settings.legacyCleanupTitle", "清除旧版安装记录"),
                i18n::tf("settings.legacyCleanupConfirm", &[name]),
                i18n::t("settings.legacyCleanup"),
                false,
            )
        } else {
            (
                i18n::t("settings.legacyTitle"),
                i18n::t("settings.legacyHint"),
                i18n::t("settings.legacyUninstall"),
                true,
            )
        };
        self.ask_confirm(
            title,
            text,
            ok,
            danger,
            Box::new(move |this, cx| {
                this.legacy_busy = true;
                cx.notify();
                let svc = Arc::clone(&this.service);
                let task = cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move { svc.uninstall_legacy_iss(&id) })
                        .await;
                    this.update(cx, |this, cx| {
                        this.legacy_busy = false;
                        match res {
                            Ok(r) => {
                                let msg = if r.fallback {
                                    i18n::t("toast.legacyResidueCleared")
                                } else if r.version_recorded {
                                    i18n::t("toast.legacyUninstalledVersion")
                                } else if !r.version.is_empty() {
                                    i18n::t("toast.legacyUninstalledNoVersion")
                                } else {
                                    i18n::t("toast.legacyUninstalled")
                                };
                                this.push_toast(msg, crate::overlay::Tone::Success, cx);
                                this.refresh_legacy_bg(cx, true);
                            }
                            Err(e) => this.push_toast(e, crate::overlay::Tone::Danger, cx),
                        }
                        cx.notify();
                    })
                    .ok();
                });
                this.push_task(task);
            }),
            cx,
        );
    }

    /// 主题切换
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

        set_in(&self.lang_parser.path_input, "langparser.pathPh", window, cx);
        set_in(
            &self.lang_parser.search_input,
            "langparser.searchPh",
            window,
            cx,
        );
        set_in(
            &self.lang_parser.file_filter,
            "langparser.fileFilterPh",
            window,
            cx,
        );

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

        set_in(&self.tools.tfa_unpack_src, "tools.tfaSourcePh", window, cx);
        set_in(&self.tools.tfa_unpack_out, "tools.tfaOutputPh", window, cx);
        set_in(&self.tools.tfa_pack_src, "tools.tfaPackSourcePh", window, cx);
        set_in(&self.tools.tfa_pack_out, "tools.tfaOutputPh", window, cx);

        #[cfg(feature = "swf")]
        if let Some(swf) = &self.swf {
            let swf = swf.clone();
            swf.update(cx, |ws, cx| ws.refresh_placeholders(window, cx));
        }
    }

    fn cycle_ui_lang(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    /// 模组页当前生效目标：临时查看优先，否则活跃目标。
    pub(crate) fn mods_effective_target(&self) -> String {
        self.mods_view_target
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| self.active_target())
    }

    /// 模组列表「视图签名」：影响列表内容的全部输入都在这里。
    /// 只在渲染期比较（几个小对象 hash，成本可忽略），所以不需要在每个 setter 里手动挂钩。
    fn mods_view_signature(&self, cx: &Context<Self>) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.mods_status.hash(&mut h);
        self.mods_tag.hash(&mut h);
        self.mods_author.hash(&mut h);
        self.mods_conflict_only.hash(&mut h);
        self.mods_update_only.hash(&mut h);
        self.mods_sort_name.hash(&mut h);
        self.mods_sort_desc.hash(&mut h);
        self.mods_view_target.hash(&mut h);
        self.mods_effective_target().hash(&mut h);
        self.search.read(cx).value().hash(&mut h);
        h.finish()
    }

    /// 列表内容一变就把滚动位置拉回顶部。
    ///
    /// 之前的问题：从 100 条筛到 5 条时滚动偏移还停在原处，viewport 里会是一片空白，
    /// 看起来像「筛选后什么都没有」。用签名对比的好处是**只认内容变化**——
    /// 用户自己滚动不会改签名，所以不会被强行拉回去。
    pub(crate) fn maybe_reset_mods_scroll(&mut self, cx: &Context<Self>) {
        if self.page != Page::Mods {
            return;
        }
        let sig = self.mods_view_signature(cx);
        if sig != self.mods_view_sig {
            self.mods_view_sig = sig;
            self.mods_scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(0.)));
        }
    }

    fn compute_mods_item_sizes(&self, list: &[usize]) -> Vec<gpui_kit::gpui::Size<gpui_kit::Pixels>> {
        let base_h = crate::pages::mods::MOD_ROW_H_BASE;
        let open = self.mods_conflicts_open.as_deref();
        list.iter()
            .map(|&ix| {
                let h = if let Some(m) = self.mods.get(ix) {
                    if open == Some(m.file_name.as_str()) && !m.conflicts.is_empty() {
                        let rows = m.conflicts.len().div_ceil(3);
                        base_h + 20. + (rows as f32) * 28.
                    } else {
                        base_h
                    }
                } else {
                    base_h
                };
                gpui_kit::gpui::Size::new(gpui_kit::px(0.), gpui_kit::px(h))
            })
            .collect()
    }

    /// 按需重算「过滤 + 排序」后的列表。
    ///
    /// 之前 `mods_panel` 每帧调用 `mod_list()`：每帧 clone 100 个 Mod（含 String /
    /// Vec<String> 字段）+ 一次排序 ≈130µs，纯浪费——只有筛选条件或数据本身变了
    /// 才需要重算。这里用 `mods_view_sig + mods_rev` 做守卫。
    ///
    /// 注意必须在 `mods_panel` 之前调用（`render` 里紧挨着归顶逻辑）。
    pub(crate) fn refresh_mods_list(&mut self, cx: &Context<Self>) {
        if self.page != Page::Mods {
            return;
        }
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.mods_view_sig.hash(&mut h);
        self.mods_rev.hash(&mut h);
        // 只有启用/禁用筛选依赖开关状态。普通视图沿用滚动锚点。
        if self.mods_status != 0 {
            self.mods_toggle_revision.hash(&mut h);
        }
        // 「有更新」集合异步到达/变化时,筛选结果要跟着重算(不计入滚动归顶签名)
        self.mods_update_rev.hash(&mut h);
        self.mods_update_only.hash(&mut h);
        let sig = h.finish();
        if sig != self.mods_list_sig {
            self.mods_list_sig = sig;
            let list = self.mod_list_indices(cx);
            let sizes = self.compute_mods_item_sizes(&list);
            self.mods_list_cache = std::rc::Rc::new(list);
            self.mods_item_sizes = std::rc::Rc::new(sizes);
            self.mods_conflicts_sizes_for = self.mods_conflicts_open.clone();
        } else if self.mods_conflicts_sizes_for != self.mods_conflicts_open {
            let sizes = self.compute_mods_item_sizes(&self.mods_list_cache);
            self.mods_item_sizes = std::rc::Rc::new(sizes);
            self.mods_conflicts_sizes_for = self.mods_conflicts_open.clone();
        }
        if let Some(offset) = self.mods_scroll_override.take() {
            self.mods_scroll.set_offset(gpui_kit::point(gpui_kit::px(0.), -offset));
        }
    }

    /// 模组页行内「有更新」提示计算。
    ///
    /// 与目录页安装态同一套哈希机制,但键换成**本地模组名**:①后台扫当前查看
    /// 目标的本地内容哈希;②服务端反查(进程级缓存,与目录页共用);③哈希被
    /// 反查到且 ≠ 该 mod 最新文件哈希 → 记入「有更新」集合。
    /// **哈希反查不到的自装模组完全不接入 Trovesaurus 更新**(需求语义)。
    /// 目录数据用完整目录的 6h 磁盘缓存;反查失败不落签名,下次触发重试。
    pub(crate) fn refresh_mods_update(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Mods || self.mods_update_busy {
            return;
        }
        let target = self.mods_effective_target();
        if target.is_empty() {
            self.mods_update = None;
            return;
        }
        let cur_sig = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            target.hash(&mut h);
            self.mods_rev.hash(&mut h);
            self.catalog.data_rev.hash(&mut h);
            h.finish()
        };
        if self.mods_update_sig == cur_sig && self.mods_update.is_some() {
            return;
        }
        self.mods_update_busy = true;
        let revision = (self.mods_rev, self.catalog.data_rev);
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let scan_target = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let local = svc.mod_content_hashes(&scan_target).ok()?;
                    if local.is_empty() {
                        return Some(HashMap::new());
                    }
                    let hashes: Vec<_> = local.values().cloned().collect();
                    let resolved = modcatalog::resolve_hashes_cached(&hashes)?;
                    if resolved.is_empty() {
                        return Some(HashMap::new());
                    }
                    let catalog = modcatalog::load_update_catalog_shared().ok()?;
                    let states = modcatalog::install_states_with_hot(
                        &catalog.all,
                        &local,
                        Some(&resolved),
                        Some(&catalog.hot_file_ids),
                    );
                    let mut stems = HashMap::new();
                    for (id, state) in states {
                        if state.needs_update {
                            if let Some(stem) = state.local_stem {
                                stems.insert(stem, id);
                            }
                        }
                    }
                    Some(stems)
                })
                .await;
            this.update(cx, |this, cx| {
                this.mods_update_busy = false;
                if target != this.mods_effective_target()
                    || revision != (this.mods_rev, this.catalog.data_rev)
                {
                    // 旧请求不能覆盖切换目标或重新扫描后的结果。
                    this.refresh_mods_update(cx);
                    return;
                }
                if result.is_some() {
                    this.mods_update_sig = cur_sig;
                }
                this.mods_update = Some(result.unwrap_or_default());
                this.mods_update_rev = this.mods_update_rev.wrapping_add(1);
                cx.notify();
            })
            .ok();
        }));
    }

    /// 离开模组页：恢复活跃目标的启禁档案（对齐 mygo modsLeave → ApplyModProfile）。
    pub(crate) fn mods_leave(&mut self) {
        self.mods_view_target = None;
        self.mods_conflicts_open = None;
        let active = self.active_target();
        if !active.is_empty() {
            // 恢复活跃目标的启禁档案到 Trove.cfg(档案在配置里,直接写回)
            let _ = self.service.resync_mod_profile(&active);
        }
    }

    /// 设置搜索词(冲突明细点名字用;需要 window 才能写 InputState)。
    pub(crate) fn set_mods_search(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.search.clone();
        state.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    /// 模组页「有更新」徽章点击:跳到目录页并预填该模组名搜索,
    /// 让用户直接看到带「更新」按钮的那一行。
    pub(crate) fn jump_to_catalog_update(
        &mut self,
        stem: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 优先用目录里的正式名称(搜索匹配目录项的 name/author/description);
        // 目录数据还没装载时退回本地文件名兜底
        let mod_id = self.mods_update.as_ref().and_then(|m| m.get(&stem));
        let query = mod_id
            .and_then(|id| {
                self.catalog
                    .all
                    .as_ref()
                    .and_then(|all| all.iter().find(|m| &m.id == id))
                    .map(|m| m.name.clone())
            })
            .unwrap_or_else(|| stem.clone());
        self.catalog.filter_type.clear();
        self.catalog.author_filter.clear();
        self.catalog.list_sig = u64::MAX;
        self.switch_page(Page::Catalog, cx);
        let search = self.catalog.search.clone();
        search.update(cx, |s, cx| s.set_value(query, window, cx));
        cx.notify();
    }

    /// 清空全部筛选（搜索/状态/分类/作者/冲突）。
    pub(crate) fn clear_mod_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mods_status = 0;
        self.mods_tag.clear();
        self.mods_author.clear();
        self.mods_conflict_only = false;
        self.mods_update_only = false;
        // 搜索词也在筛选判定里（mods_filters_active 含 search）：只搜过关键词时
        // 不清它，「清除筛选」看起来就是毫无反应
        self.search.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
        });
        cx.notify();
    }

    pub(crate) fn mods_filters_active(&self, cx: &Context<Self>) -> bool {
        !self.search.read(cx).value().is_empty()
            || !self.mods_tag.is_empty()
            || !self.mods_author.is_empty()
            || self.mods_status != 0
            || self.mods_conflict_only
            || self.mods_update_only
    }

    /// 排序：同键再点翻转方向，换键重置为升序。
    pub(crate) fn select_mod_sort(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let is_name = key == "name";
        if self.mods_sort_name == is_name {
            self.mods_sort_desc = !self.mods_sort_desc;
        } else {
            self.mods_sort_name = is_name;
            self.mods_sort_desc = false;
        }
        cx.notify();
    }

    /// 删除确认浮层的「删除」。
    pub(crate) fn confirm_delete_mod(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.mod_delete_ask.take() else { return };
        self.delete_mod(file, cx);
    }

    /// 冲突确认浮层的「仍然启用」：跳过检查直接启用。
    pub(crate) fn confirm_conflict_enable(&mut self, cx: &mut Context<Self>) {
        let Some((file, _)) = self.mod_conflict_ask.take() else { return };
        self.apply_toggle_mod(file, true, cx);
    }

    /// 启禁入口：启用且列表里有与它冲突的已启用模组时，先弹冲突确认（mygo toggleMod）。
    pub(crate) fn toggle_mod(&mut self, file_name: String, enable: bool, cx: &mut Context<Self>) {
        if enable {
            let conflicts: Vec<String> = self
                .mods
                .iter()
                .find(|m| m.file_name == file_name)
                .map(|m| m.conflicts.clone())
                .unwrap_or_default();
            let blocking: Vec<String> = conflicts
                .into_iter()
                .filter(|c| {
                    self.mods
                        .iter()
                        .any(|m| &m.file_name == c && m.enabled)
                })
                .collect();
            if !blocking.is_empty() {
                self.mod_conflict_ask = Some((file_name, blocking));
                cx.notify();
                return;
            }
        }
        self.apply_toggle_mod(file_name, enable, cx);
    }

    /// 文件监听也会看到本应用刚写入的 Trove.cfg。仅外部状态确实变化时刷新列表。
    fn refresh_enabled(&mut self, target: String, cx: &mut Context<Self>) {
        let revision = self.mods_toggle_revision;
        let scan = self.mods_reload_revision;
        self.push_task(cx.spawn(async move |this, cx| {
            // 给外部编辑器保存文件的时间，与目录变化的防抖间隔保持一致。
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            let disabled = cx
                .background_executor()
                .spawn(async { game::disabled_mods() })
                .await;
            this.update(cx, |this, cx| {
                if scan != this.mods_reload_revision
                    || revision != this.mods_toggle_revision
                    || !target.eq_ignore_ascii_case(&this.mods_effective_target())
                {
                    return;
                }
                if this.mods_loading {
                    // 已在进行的扫描可能在配置写入之前读取了旧值。
                    this.reload_mods(cx);
                } else if sync_enabled(&mut this.mods, &disabled) {
                    this.mods_toggle_revision = this.mods_toggle_revision.wrapping_add(1);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// 实际执行启禁（单文件在途锁，防连点）。
    pub(crate) fn apply_toggle_mod(
        &mut self,
        file_name: String,
        enable: bool,
        cx: &mut Context<Self>,
    ) {
        if self.mod_toggle_busy.contains(&file_name) {
            return;
        }
        self.mod_toggle_busy.insert(file_name.clone());
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let fname = file_name.clone();
        let known = toggle_metadata(&self.mods, &file_name, enable);
        let revision = self.mods_toggle_revision;
        let scan = self.mods_reload_revision;
        self.push_task(cx.spawn(async move |this, cx| {
            let (target, res) = cx
                .background_executor()
                .spawn(async move {
                    let res = svc
                        .toggle_mod(&target, &fname, enable, &known)
                        .map(|()| game::disabled_mods());
                    (target, res)
                })
                .await;
            this.update(cx, |this, cx| {
                this.mod_toggle_busy.remove(&file_name);
                let overlapped = revision != this.mods_toggle_revision;
                this.mods_toggle_revision = this.mods_toggle_revision.wrapping_add(1);
                match &res {
                    Ok(_) => {
                        let key = if enable {
                            "toast.modEnabled"
                        } else {
                            "toast.modDisabled"
                        };
                        this.push_toast(
                            i18n::tf(key, &[file_name]),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                    }
                    Err(e) => this.push_toast(e.clone(), crate::overlay::Tone::Danger, cx),
                }
                // 并行写入的回调顺序不保证与落盘顺序一致。最后一个回调统一校准，
                // 包括某次写入成功、另一次失败的情况。目录变化仍由文件监听触发扫描。
                if !this.mod_toggle_busy.is_empty() {
                    return;
                }
                if overlapped
                    || this.mods_loading
                    || scan != this.mods_reload_revision
                    || target != this.mods_effective_target()
                {
                    this.reload_mods(cx);
                } else if let Ok(disabled) = res {
                    sync_enabled(&mut this.mods, &disabled);
                }
            })
            .ok();
        }));
    }

    pub(crate) fn delete_mod(&mut self, file_name: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        let target = self.mods_effective_target();
        let fname = file_name.clone();
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { svc.delete_mod(&target, &fname) })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.push_toast(
                            i18n::tf("toast.modDeleted", &[file_name]),
                            crate::overlay::Tone::Success,
                            cx,
                        );
                        this.reload_mods(cx);
                    }
                    Err(e) => {
                        this.push_toast(e, crate::overlay::Tone::Danger, cx);
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub(crate) fn open_path(&mut self, path: String, cx: &mut Context<Self>) {
        if let Err(e) = self.service.open_path(&path) {
            self.push_toast(e, crate::overlay::Tone::Danger, cx);
        }
    }

    /// 通用后台操作：跑一个阻塞动作，回来后统一刷新列表与提示。
    pub(crate) fn spawn_action<F>(&mut self, cx: &mut Context<Self>, work: F)
    where
        F: FnOnce(Arc<Service>) -> Result<String, String> + Send + 'static,
    {
        let svc = Arc::clone(&self.service);
        let task = cx.spawn(async move |this, cx| {
            let res = cx.background_executor().spawn(async move { work(svc) }).await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(msg) => {
                        if !msg.is_empty() {
                            // web:动作反馈一律右下角 toast(顶部 notice 只放常驻公告)
                            this.push_toast(msg, crate::overlay::Tone::Success, cx);
                        }
                        this.reload_mods(cx);
                        this.reload_game_facts(cx);
                        this.refresh_legacy_bg(cx, true);
                    }
                    Err(e) => this.push_toast(e, crate::overlay::Tone::Danger, cx),
                }
                cx.notify();
            })
            .ok();
        });
        self.push_task(task);
    }

    /// 当前窗口优先，前后各预取少量行。每批完成时重读滚动位置，丢弃旧目录的结果。
    fn load_thumbs(&mut self, cx: &mut Context<Self>) {
        if !self.window_visible || self.page != Page::Mods || self.thumb_loading || self.mods_loading {
            return;
        }
        let scroll_top = (-f32::from(self.mods_scroll.offset().y)).max(0.);
        let top = (scroll_top / crate::pages::mods::MOD_ROW_H_BASE).floor() as usize;
        let height = f32::from(self.mods_scroll.bounds().size.height);
        let range = thumb_range(top, height, self.mods_list_cache.len());
        let visible = &self.mods_list_cache[range.clone()];
        if self.thumbs.len() > 96 {
            self.thumbs.retain(|ix, _| visible.contains(ix));
        }
        if self.row_text.len() > 128 {
            self.row_text.retain(|ix, _| visible.contains(ix));
        }
        let split = top.saturating_sub(range.start).min(visible.len());
        let names: Vec<_> = visible[split..]
            .iter()
            .chain(visible[..split].iter().rev())
            .copied()
            .filter(|ix| {
                !self.mods[*ix].preview_path.trim().is_empty() && !self.thumbs.contains_key(ix)
            })
            .take(8)
            .map(|ix| (ix, self.mods[ix].file_name.clone()))
            .collect();
        if names.is_empty() {
            return;
        }
        let target = self.mods_effective_target();
        let rev = self.mods_rev;
        let svc = Arc::clone(&self.service);
        let cache = Arc::clone(&self.preview_cache);
        self.thumb_loading = true;
        self.push_task(cx.spawn(async move |this, cx| {
            let mut batch = Vec::with_capacity(names.len());
            for (ix, name) in names {
                let svc = Arc::clone(&svc);
                let target = target.clone();
                let cache = Arc::clone(&cache);
                batch.push(cx.background_executor().spawn(async move {
                    let img = svc
                        .mod_preview_path(&target, &name)
                        .ok()
                        .and_then(|path| cache.load(&path, false))
                        .map(|(image, _, _)| image);
                    (ix, img)
                }));
            }
            let mut results = Vec::with_capacity(batch.len());
            for task in batch {
                results.push(task.await);
            }
            this.update(cx, |this, cx| {
                this.thumb_loading = false;
                if rev == this.mods_rev && target == this.mods_effective_target() {
                    let changed = results.iter().any(|(_, img)| img.is_some());
                    this.thumbs.extend(results);
                    if changed && this.page == Page::Mods {
                        this.mods_viewport.update(cx, |_, cx| cx.notify());
                    }
                }
                this.load_thumbs(cx);
            })
            .ok();
        }));
    }

    /// 游戏是否在运行：进程快照在本机要 18ms 左右，**同步版只给需要立刻判定正确性的
    /// 操作门用**（见 prompts::run_if_game_closed）；页面展示走 [`Self::refresh_game_running_bg`]。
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
                let msg = if report.has_fail() {
                    "启动自检发现异常项，请查看下方提示"
                } else if report.has_warn() {
                    "启动自检完成，存在可疑警告项"
                } else {
                    "启动自检完成，未发现明显异常"
                };
                let tone = if report.has_fail() {
                    crate::overlay::Tone::Danger
                } else if report.has_warn() {
                    crate::overlay::Tone::Warn
                } else {
                    crate::overlay::Tone::Success
                };
                this.launch_diag_report = Some(report);
                this.push_toast(msg, tone, cx);
                cx.notify();
            });
        });
        task.detach();
    }

    pub(crate) fn launch_diag_clear(&mut self, cx: &mut Context<Self>) {
        self.launch_diag_report = None;
        self.launch_etw_result = None;
        self.launch_etw_ta = None;
        self.launch_etw_expanded = false;
        self.launch_verify_result = None;
        self.push_toast("已清空自检与抓拍记录", crate::overlay::Tone::Info, cx);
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
            "正在验证结论：尝试直接启动 Trove_x64.exe（观察 5 秒后自动关闭）",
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
            self.push_toast("正在停止抓拍并整理结果...", crate::overlay::Tone::Info, cx);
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
        self.push_toast(
            "正在准备抓拍：允许管理员授权后，请立刻切回 Glyph 点「游玩」（最长 60s）",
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
                        format!(
                            "抓拍完成（{}s）：记录到 {} 条相关事件",
                            res.duration_secs, res.matched_events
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
    fn captcha_tick(&mut self, cx: &mut Context<Self>) -> bool {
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

    // ---------- 渲染 ----------

    /// 自绘标题栏：品牌 + 页面名 + 主题钮 + 最小化/最大化/关闭。
    /// 对齐 mygo `titlebar()`/`capButton()`：refined 38px 细线；prism 40px 无边框 +
    /// 底部 3px 彩虹条。GPUI 在 `appears_transparent: true` 时不再画系统标题栏，
    /// 拖动走 HTCAPTION 原生通道(`WindowControlArea::Drag`)，三键中 Min/Max
    /// 也走原生命中(HTMINBUTTON/HTMAXBUTTON)，✕ 与主题钮保持纯 client 点击。
    fn titlebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let prism = p.is_prism();
        let page_name = match self.page {
            Page::ModTools => i18n::t("modtools.title"),
            Page::Tools => i18n::t("tools.title"),
            Page::LangParser => i18n::t("langparser.title"),
            Page::Swf => i18n::t("swf.title"),
            Page::Main => i18n::t("nav.main"),
            Page::Launch => i18n::t("nav.launch"),
            Page::Mods => i18n::t("nav.mods"),
            Page::Catalog => i18n::t("nav.catalog"),
            Page::Settings => i18n::t("nav.settings"),
            Page::Feedback => i18n::t("nav.feedback"),
            Page::About => i18n::t("nav.about"),
        };
        let dark = self.cfg.theme != "light";

        crate::shared_ui::titlebar_frame(&p)
            .w_full()
            .window_control_area(gpui_kit::WindowControlArea::Drag)
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .child(crate::shared_ui::titlebar_brand(&p, page_name))
                    .when(!self.cfg.active_target.is_empty(), |el| {
                        let label = trovepal_core::gamedir::target_label_id(&self.cfg.active_target);
                        let can_select = self.targets.len() >= 2;
                        let open = self.target_menu_open;
                        let mut pill = h_flex()
                            .id("title-target-switch")
                            .items_center()
                            .gap(px(5.))
                            .h(px(24.))
                            .px(px(8.))
                            .rounded(p.radius_sm())
                            .border_1()
                            .border_color(if open { p.accent } else { p.line2 })
                            .bg(if open { p.accent_soft } else { p.panel })
                            .occlude()
                            .child(
                                crate::widgets::icon("target", true, 12.)
                                    .text_color(p.accent_text),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(if open { p.ink } else { p.ink2 })
                                    .whitespace_nowrap()
                                    .child(label),
                            )
                            .when(can_select, |el| {
                                el.child(
                                    crate::widgets::icon("chevDown", true, 12.)
                                        .text_color(if open { p.accent_text } else { p.ink3 }),
                                )
                            });
                        if can_select {
                            pill = pill
                                .cursor_pointer()
                                .hover(move |s| s.border_color(p.accent).text_color(p.ink))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.target_menu_open = !this.target_menu_open;
                                    cx.notify();
                                }));
                            el.child(crate::widgets::with_tip(pill, i18n::t("titlebar.selectTarget")))
                        } else {
                            el.child(pill)
                        }
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .window_control_area(gpui_kit::WindowControlArea::Drag),
            )
        .child(
            h_flex()
                .items_center()
                .gap(px(1.))
                .child({
                    let cur_code = self.cfg.ui_lang.as_str();
                    let next_label = if self.ui_langs.len() >= 2 {
                        let next_ix = self
                            .ui_langs
                            .iter()
                            .position(|l| l.code == cur_code)
                            .map(|i| (i + 1) % self.ui_langs.len())
                            .unwrap_or(0);
                        self.ui_langs[next_ix].name.clone()
                    } else if cur_code.starts_with("zh") {
                        "English".to_string()
                    } else {
                        "简体中文".to_string()
                    };
                    let tip = if cur_code.starts_with("zh") {
                        format!("切换语言 → {next_label}")
                    } else {
                        format!("Switch language → {next_label}")
                    };
                    let mut el = div()
                        .id("cap-lang")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(if prism { 30. } else { 26. }))
                        .rounded(px(if prism { 8. } else { 5. }))
                        .cursor_pointer()
                        .occlude();
                    if prism {
                        el = el
                            .h(px(28.))
                            .border_2()
                            .border_color(p.line2)
                            .bg(p.panel)
                            .shadow(crate::widgets::hard_shadow(&p, 2.))
                            .text_color(p.ink2);
                    } else {
                        el = el.text_color(p.ink3).hover(move |s| {
                            s.bg(p.hover).text_color(p.ink)
                        });
                    }
                    let el = crate::widgets::with_tip(el, tip);
                    el.child(
                        crate::widgets::icon("globe", !prism, 14.).text_color(if prism {
                            p.ink2
                        } else {
                            p.ink3
                        }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.cycle_ui_lang(window, cx)))
                })
                .child({
                    // 主题钮（prism：30×28 描边硬阴影，图标随明暗换色）
                    // web Shell.tsx：暗色显示月亮（点击去亮色），亮色显示太阳
                    let (theme_ico, theme_tip) = if dark {
                        (
                            "moon",
                            format!("{} · Ctrl+T", i18n::t("titlebar.toLight")),
                        )
                    } else {
                        (
                            "sun",
                            format!("{} · Ctrl+T", i18n::t("titlebar.toDark")),
                        )
                    };
                    let mut el = div()
                        .id("cap-theme")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(if prism { 30. } else { 26. }))
                        .rounded(px(if prism { 8. } else { 5. }))
                        .cursor_pointer()
                        .occlude();
                    if prism {
                        el = el
                            .h(px(28.))
                            .border_2()
                            .border_color(p.line2)
                            .bg(p.panel)
                            .shadow(crate::widgets::hard_shadow(&p, 2.))
                            .text_color(if dark { p.moon_icon } else { p.sun_ico });
                    } else {
                        el = el.text_color(p.ink3).hover(move |s| {
                            s.bg(p.hover).text_color(p.ink)
                        });
                    }
                    let el = crate::widgets::with_tip(el, theme_tip);
                    el.child(
                        crate::widgets::icon(theme_ico, !prism, 14.).text_color(if prism {
                            if dark { p.moon_icon } else { p.sun_ico }
                        } else {
                            p.ink3
                        }),
                    )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx)))
                })
                .child(if prism {
                    div().w(px(2.)).h(px(16.)).bg(p.line_soft).mx(px(6.))
                } else {
                    div().w(px(1.)).h(px(13.)).bg(p.line2).mx(px(5.))
                })
                .child(self.cap_button(&p, "cap-min", "minimize", i18n::t("titlebar.minimize"), false)
                    // HTMINBUTTON:系统原生命中通道(hover 系统高亮)
                    .window_control_area(gpui_kit::WindowControlArea::Min)
                    .on_click(|_, window, _| window.minimize_window()))
                .child(self.cap_button(
                    &p,
                    "cap-max",
                    if self.maximized { "restore" } else { "maximize" },
                    if self.maximized {
                        i18n::t("titlebar.restore")
                    } else {
                        i18n::t("titlebar.maximize")
                    },
                    false,
                )
                // HTMAXBUTTON:悬停出 Win11 Snap Layouts 面板(对齐 mygo MaximizeButton)
                .window_control_area(gpui_kit::WindowControlArea::Max)
                .on_click(|_, window, _| window.zoom_window()))
                .child(self.cap_button(&p, "cap-close", "close", i18n::t("titlebar.toTray"), true)
                    .on_click(cx.listener(|this, _, _, cx| this.ask_quit(cx)))),
        )
    }

    /// 标题栏三键（mygo capButton；refined 30×26 / prism 40×28；关闭悬停变红）。
    fn cap_button(
        &self,
        p: &crate::theme::Palette,
        id: &'static str,
        ico: &'static str,
        tip: String,
        danger: bool,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let prism = p.is_prism();
        let (w, h) = if prism { (40., 28.) } else { (30., 26.) };
        let mut el = div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(w))
            .h(px(h))
            .rounded(px(5.))
            .cursor_pointer()
            .text_color(p.ink3)
            .occlude();
        if danger {
            // 关闭：refined 红底白字；prism 珊瑚底深字
            el = el.hover(move |s| {
                if prism {
                    s.bg(p.coral).text_color(p.ink)
                } else {
                    s.bg(p.bad).text_color(p.on_bad())
                }
            });
        } else {
            el = el.hover(move |s| s.bg(p.hover).text_color(p.ink));
        }
        let el = crate::widgets::with_tip(el, tip);
        el.child(crate::widgets::icon(ico, !prism, 14.).text_color(p.ink3))
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let mods_sub = if self.mods.is_empty() {
            i18n::t("nav.modsTagline")
        } else {
            i18n::tf("nav.modsCount", &[self.mods.len().to_string()])
        };
        let main_sub = if self.state.current_version.is_empty() {
            i18n::t("main.badge.idle")
        } else {
            i18n::tf("nav.currentVer", std::slice::from_ref(&self.state.current_version))
        };

        crate::shared_ui::sidebar(&p, self.sidebar_account_bar(&p, cx))
            .child(
                v_flex()
                    .gap(px(2.))
                    .child(crate::shared_ui::nav_group_label(&p, i18n::t("nav.groupHome")))
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 0, "nav-main", "refresh",
                            i18n::t("nav.main"), main_sub, "Ctrl+1",
                            self.page == Page::Main, 0,
                            self.state.phase == "deferred"
                                && !self.state.latest_version.is_empty(),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Main, cx))),
                    )
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 4, "nav-launch", "spark",
                            i18n::t("nav.launch"), i18n::t("nav.launchTagline"), "",
                            self.page == Page::Launch, 0,
                            false,
                        )
                        .when(self.game_update_active() || self.captcha_active(), |el| {
                            el.child(
                                h_flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(4.))
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .border_1()
                                    .border_color(p.good.opacity(0.32))
                                    .bg(p.good.opacity(0.10))
                                    .text_size(px(10.))
                                    .font_weight(crate::widgets::W600)
                                    .text_color(p.good_text)
                                    .child(div().size(px(4.)).rounded_full().bg(p.good))
                                    .child(i18n::t("nav.launchActive")),
                            )
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Launch, cx))),
                    )
                    .child(crate::shared_ui::nav_group_label(&p, i18n::t("nav.groupMods")))
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 1, "nav-mods", "mods",
                            i18n::t("nav.mods"), mods_sub, "Ctrl+2",
                            self.page == Page::Mods, self.mods.len(), false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Mods, cx))),
                    )
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 2, "nav-catalog", "download",
                            i18n::t("nav.catalog"), i18n::t("nav.catalogTagline"), "Ctrl+5",
                            self.page == Page::Catalog, 0, false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Catalog, cx))),
                    )
                    .child(
                        crate::shared_ui::nav_entry(
                            &p, 7, "nav-modtools", "box",
                            i18n::t("nav.modTools"), i18n::t("nav.modToolsTagline"), "",
                            self.page == Page::ModTools, 0, false,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.ensure_mod_tools_defaults(window, cx);
                            this.switch_page(Page::ModTools, cx);
                        })),
                    )
                    .child(crate::shared_ui::nav_group_label(&p, i18n::t("nav.groupTools")))
                    .child({
                        let beta_badge = || {
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(p.accent.opacity(0.32))
                                .bg(p.accent_soft)
                                .text_size(px(10.))
                                .font_weight(crate::widgets::W600)
                                .text_color(p.accent_text)
                                .child(i18n::t("swf.beta"))
                        };
                        v_flex()
                            .w_full()
                            .gap(px(2.))
                            .child(
                                crate::shared_ui::nav_entry(
                                    &p, 6, "nav-tools", "box",
                                    i18n::t("nav.tools"), i18n::t("nav.toolsTagline"), "",
                                    self.page == Page::Tools, 0, false,
                                )
                                .child(beta_badge())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ensure_tools_defaults(window, cx);
                                    this.switch_page(Page::Tools, cx);
                                })),
                            )
                            .child(
                                crate::shared_ui::nav_entry(
                                    &p, 8, "nav-langparser", "infoCircle",
                                    i18n::t("nav.langParser"), i18n::t("nav.langParserTagline"), "",
                                    self.page == Page::LangParser, 0, false,
                                )
                                .child(beta_badge())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.ensure_lang_parser_defaults(window, cx);
                                    this.switch_page(Page::LangParser, cx);
                                })),
                            )
                            .when(cfg!(feature = "swf"), |el| {
                                el.child(
                                    crate::shared_ui::nav_entry(
                                        &p, 5, "nav-swf", "folder",
                                        i18n::t("swf.title"), i18n::t("swf.subtitle"), "",
                                        self.page == Page::Swf, 0, false,
                                    )
                                    .child(beta_badge())
                                    .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Swf, cx))),
                                )
                            })
                    }),
            )
            .child(div().flex_1())
            .child({
                // 底部：设置 / 问题反馈 / 关于（退出已交给标题栏关闭与托盘，主题切换在标题栏）
                crate::shared_ui::sidebar_footer(&p)
                    .child(
                        crate::shared_ui::foot_entry(
                            &p,
                            "nav-settings",
                            "gear",
                            i18n::t("nav.settings"),
                            "Ctrl+3",
                            self.page == Page::Settings,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Settings, cx))),
                    )
                    .child(
                        crate::shared_ui::foot_entry(
                            &p,
                            "foot-feedback",
                            "infoCircle",
                            i18n::t("nav.feedback"),
                            "",
                            self.page == Page::Feedback,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::Feedback, cx))),
                    )
                    .child(
                        crate::shared_ui::foot_entry(
                            &p,
                            "foot-about",
                            "info",
                            i18n::t("nav.about"),
                            "",
                            self.page == Page::About,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::About, cx))),
                    )
            })
    }

    fn statusbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::theme::palette(self.skin, self.cfg.theme != "light");
        let prism = p.is_prism();
        let phase = self.state.phase.as_str();
        let busy = matches!(phase, "checking" | "downloading" | "installing");
        let tone = match phase {
            "error" | "failed" => p.bad,
            "uptodate" | "updated" => p.good,
            "checking" | "downloading" | "installing" => p.sky,
            _ => p.ink3,
        };
        let mono_font = cx.theme().mono_font_family.clone();
        let line = {
            let text = self.state.display_text();
            if text.is_empty() {
                i18n::t("main.badge.idle")
            } else {
                text
            }
        };

        // 状态点：refined 5px；prism 8px + 1.5px 描边。忙碌时 1.2s 往返脉冲
        let dot_size = if prism { 8. } else { 5. };
        let mut base_dot = div()
            .size(px(dot_size))
            .rounded_full()
            .bg(tone)
            .flex_none();
        if prism {
            base_dot = base_dot
                .size(px(dot_size + 3.))
                .border_1()
                .border_color(p.line2);
        }
        let dot = if busy {
            crate::widgets::busy_pulse("status-dot-pulse", base_dot)
        } else {
            base_dot.into_any_element()
        };

        crate::shared_ui::statusbar_frame(&p).w_full().child(dot)
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .when(prism, |el| {
                        el.font_weight(crate::widgets::W700).text_color(p.ink)
                    })
                    .when(!prism, |el| el.text_color(p.ink2))
                    .whitespace_nowrap()
                    .child(line),
            )
            // 竖分隔线（mygo 同款）
            .child(div().w(px(1.)).h(px(10.)).bg(p.line2).mx(px(2.)).flex_none())
            .child(div().whitespace_nowrap().child(format!(
                "{} {}",
                i18n::t("nav.lastCheck"),
                if self.state.last_check_at.is_empty() {
                    i18n::t("common.notProbed")
                } else {
                    self.state.last_check_at.clone()
                }
            )))
            .child(div().flex_1())
            .when(self.app_update.is_some(), |el| {
                let ver = self
                    .app_update
                    .as_ref()
                    .map(|u| u.version.clone())
                    .unwrap_or_default();
                el.child(
                    h_flex()
                        .id("status-new")
                        .gap_1()
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(move |style| style.bg(p.accent_soft))
                        .text_color(p.accent_text)
                        .on_click(cx.listener(|this, _, _, cx| this.switch_page(Page::About, cx)))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(crate::widgets::W600)
                                .whitespace_nowrap()
                                .child(i18n::tf("statusbar.hasNew", &[ver])),
                        ),
                )
            })
            .child(
                // 消息记录入口:最近 100 条 toast 历史
                crate::widgets::with_tip(
                    div()
                    .id("statusbar-log")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(p.ink3)
                    .hover(|s| s.bg(p.hover).text_color(p.ink))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.log_open = true;
                        cx.notify();
                    }))
                    .child(crate::widgets::icon("infoCircle", true, 14.).text_color(p.ink3)),
                    i18n::t("statusbar.logTitle"),
                ),
            )
            .child(
                div()
                    .font_family(mono_font)
                    .text_size(px(11.))
                    .child(format!("v{}", trovepal_core::service::APP_VERSION)),
            )
    }

    /// 消息记录浮层:最近 100 条 toast(新→旧)。
    fn overlay_log(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let rows: Vec<gpui_kit::AnyElement> = if self.toast_log.is_empty() {
            vec![v_flex()
                .items_center()
                .py(px(18.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("statusbar.logEmpty")),
                )
                .into_any_element()]
        } else {
            self.toast_log
                .iter()
                .rev()
                .map(|(tone, text, at)| {
                    let color = tone.toast_color(&p);
                    let ico = match tone {
                        crate::overlay::Tone::Danger => "alert",
                        crate::overlay::Tone::Warn => "warn",
                        crate::overlay::Tone::Success => "checkCircle",
                        _ => "infoCircle",
                    };
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(8.))
                        .py(px(5.))
                        .border_b_1()
                        .border_color(p.line)
                        .child(
                            div()
                                .font_family(crate::widgets::MONO_FONT)
                                .text_size(px(11.))
                                .text_color(p.ink3)
                                .flex_none()
                                .child(at.clone()),
                        )
                        .child(
                            crate::widgets::icon(ico, true, 14.)
                                .text_color(color)
                                .mt(px(2.))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(p.ink)
                                .min_w_0()
                                .child(text.clone()),
                        )
                        .into_any_element()
                })
                .collect()
        };
        let panel = crate::overlay::panel(&theme, if prism { 600. } else { 560. })
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(self.overlay_head_icon(&p, "infoCircle", crate::overlay::Tone::Accent))
                    .child(crate::overlay::title(&theme, i18n::t("statusbar.logTitle")))
                    .child(div().flex_1())
                    .child(
                        crate::widgets::icon_button(&p, "log-close", "close", i18n::t("common.close"), false,
                            |this, _, cx| {
                                this.log_open = false;
                                cx.notify();
                            }, cx),
                    ),
            )
            .child(
                div()
                    .max_h(px(430.))
                    .overflow_y_scrollbar()
                    // 右侧留出滚动条条带,避免压住消息文本
                    .pr(px(14.))
                    .child(v_flex().children(rows)),
            );
        crate::overlay::mount_closable("log", &theme, panel, cx, |this, cx| {
            this.log_open = false;
            cx.notify();
        })
    }

    /// 程序内诊断日志查看器：全文、等宽、ERROR/WARN 着色，可复制/刷新。
    ///
    /// 读整个 `gpui.log`（最长 2MB、约两万行），用虚拟列表只渲染可见行；
    /// 「复制」把原文写进剪贴板，方便用户直接贴给开发者。这里不拉起外部程序。
    fn overlay_diag_log(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let path_text = trovepal_core::diag::path().display().to_string();
        let stats = i18n::tf(
            "settings.logStats",
            &[
                self.diag_line_count.to_string(),
                self.diag_full.len().div_ceil(1024).to_string(),
            ],
        );
        let body: gpui_kit::AnyElement = match &self.diag_ta {
            Some(state) => gpui_kit::component::input::Editor::new(state)
                .readonly(true)
                .appearance(false)
                .bordered(false)
                .text_size(px(11.5))
                .w_full()
                .h(px(DIAG_VIEW_H))
                .into_any_element(),
            None => v_flex()
                .w_full()
                .h(px(DIAG_VIEW_H))
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(p.ink3)
                        .child(i18n::t("settings.logEmpty")),
                )
                .into_any_element(),
        };
        let panel = crate::overlay::panel(&theme, if prism { 780. } else { 720. })
            .max_h(px(660.))
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(self.overlay_head_icon(&p, "alert", crate::overlay::Tone::Accent))
                    .child(crate::overlay::title(&theme, i18n::t("settings.logFile")))
                    .child(div().flex_1())
                    .child(crate::widgets::icon_button(
                        &p,
                        "diag-log-close",
                        "close",
                        i18n::t("common.close"),
                        false,
                        |this, _, cx| {
                            this.diag_open = false;
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .font_family(crate::widgets::MONO_FONT)
                            .text_size(px(10.5))
                            .text_color(p.ink3)
                            .child(path_text),
                    )
                    .when(self.diag_line_count > 0, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .text_size(px(10.5))
                                .text_color(p.ink3)
                                .child(stats),
                        )
                    }),
            )
            .child(body)
            .child(
                crate::overlay::footer()
                    .child(
                        crate::widgets::button("diag-refresh")
                            .small()
                            .quiet()
                            .icon("refresh")
                            .label(i18n::t("settings.logRefresh"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.refresh_diag_log(window, cx)
                            })),
                    )
                    .child(
                        crate::widgets::button("diag-open-dir")
                            .small()
                            .quiet()
                            .icon("folder")
                            .label(i18n::t("settings.openLogDir"))
                            .render(&p)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let dir = trovepal_core::diag::dir().display().to_string();
                                this.open_path(dir, cx);
                            })),
                    ),
            );
        crate::overlay::mount_closable("diag-log", &theme, panel, cx, |this, cx| {
            this.diag_open = false;
            cx.notify();
        })
    }

    /// 文件拖入整窗提示层:压暗背景 + 8px 内缩虚线外框 + 居中导入提示卡。
    ///
    /// 画在根容器最后,盖在页面内容之上(旧版 border 画在根元素上,会被列表首行
    /// 缩略图等子元素盖住四角,出现「断层」)。虚线用 canvas 逐段画,四角连续;
    /// GPUI 无 backdrop blur,「内容虚化」用 scrim 压暗近似。
    /// 注意不加 `.occlude()`:drop 要穿透到根容器的 on_drop。
    fn drag_overlay(&self, _window: &Window, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme().clone();
        let p = crate::theme::palette(
            crate::theme::active_skin(),
            theme.mode == gpui_kit::component::ThemeMode::Dark,
        );
        let prism = p.is_prism();
        let chip = h_flex()
            .gap(px(14.))
            .px(px(28.))
            .py(px(18.))
            .rounded(px(if prism { 16. } else { 12. }))
            .bg(p.panel)
            .border_1()
            .border_color(p.accent.opacity(0.6))
            .when(prism, |el| {
                el.border_2()
                    .border_color(p.line2)
                    .shadow(crate::widgets::hard_shadow(&p, 4.))
            })
            .when(!prism, |el| {
                el.shadow(vec![gpui_kit::BoxShadow {
                    color: p.shadow,
                    offset: gpui_kit::point(px(0.), px(16.)),
                    blur_radius: px(36.),
                    spread_radius: px(-22.),
                    inset: false,
                }])
            })
            .child(
                div()
                    .size(px(52.))
                    .rounded(px(if prism { 14. } else { 12. }))
                    .bg(p.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_none()
                    .child(crate::widgets::icon("upload", !prism, 26.).text_color(p.accent)),
            )
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(crate::widgets::W650)
                    .text_color(p.ink)
                    .child(i18n::t(match self.page {
                        Page::Swf => "swf.empty",
                        Page::ModTools => "modtools.dropHint",
                        Page::LangParser => "langparser.dropHint",
                        _ => "mods.dropHint",
                    })),
            );
        v_flex()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            // 内缩 8px 的虚线外框(web outline-offset:-8px)
            .child(
                div()
                    .absolute()
                    .inset(px(8.))
                    .child(crate::widgets::dashed_outline(p.accent, 2., 7., 7.)),
            )
            .child(chip)
            .into_any_element()
    }

    fn content(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = match self.page {
            #[cfg(feature = "swf")]
            Page::ModTools => self.page_mod_tools(window, cx).into_any_element(),
            Page::Tools => self.page_tools(window, cx).into_any_element(),
            Page::LangParser => self.page_lang_parser(window, cx).into_any_element(),
            Page::Swf => match &self.swf {
                Some(swf) => swf.clone().into_any_element(),
                None => div().into_any_element(),
            },
            #[cfg(not(feature = "swf"))]
            Page::Swf => div().into_any_element(),
            Page::Main => self.page_main(cx).into_any_element(),
            Page::Launch => self.page_launch(window, cx).into_any_element(),
            Page::Mods => self.page_mods(window, cx).into_any_element(),
            Page::Catalog => self.page_catalog(window, cx).into_any_element(),
            Page::Settings => self.page_settings(window, cx).into_any_element(),
            Page::Feedback => self.page_feedback(window, cx).into_any_element(),
            Page::About => self.page_about(window, cx).into_any_element(),
        };
        v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme.background)
            .child(body)
    // 切页进场改由 pages::stagger 逐块错峰（web .page>* page-item-in），整页动画移除
    }

    /// 字体预览：把字体字节注册进文本系统，再用它的 family 渲染样例。
    /// 读盘+ttf 解析在后台做（点的是设置页字体行，字体文件不小），注册与
    /// 状态更新回 UI 线程。
    pub(crate) fn preview_font(&mut self, file: String, cx: &mut Context<Self>) {
        let svc = Arc::clone(&self.service);
        self.push_task(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    svc.font_bytes(&file)
                        .map_err(|e| (e, crate::overlay::Tone::Danger))
                        .and_then(|bytes| {
                            let family =
                                trovepal_core::game_ttfname::family_name_from_bytes(&bytes);
                            if family.is_empty() {
                                Err((
                                    crate::pages::t_or("main.fontNoFamily", "该字体没有可用的族名"),
                                    crate::overlay::Tone::Warn,
                                ))
                            } else {
                                Ok((file, bytes, family))
                            }
                        })
                })
                .await;
            this.update(cx, |this, cx| match res {
                Err((msg, tone)) => this.push_toast(msg, tone, cx),
                Ok((file, bytes, family)) => {
                    if let Err(e) = cx
                        .text_system()
                        .add_fonts(vec![std::borrow::Cow::Owned(bytes)])
                    {
                        this.push_toast(
                            format!("注册字体失败: {e}"),
                            crate::overlay::Tone::Danger,
                            cx,
                        );
                    } else {
                        this.font_preview = Some(FontPreview { file, family });
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    pub(crate) fn overlay_font_preview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let Some(fp) = self.font_preview.as_ref() else {
            return div().into_any_element();
        };
        let family = gpui_kit::SharedString::from(fp.family.clone());
        let sample = crate::pages::t_or(
            "main.fontSample",
            "汉字 Ag 123 · 永和九年，岁在癸丑",
        );
        let panel = crate::overlay::panel(&theme, 460.)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(crate::overlay::head(
                        &theme,
                        IconName::CaseSensitive,
                        crate::overlay::Tone::Accent,
                    ))
                    .child(crate::overlay::title(&theme, fp.family.clone())),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(fp.file.clone()),
            )
            .child(
                v_flex()
                    .gap_3()
                    .p_3()
                    .rounded(px(8.))
                    .bg(theme.muted)
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_family(family.clone())
                            .text_color(theme.foreground)
                            .child(sample.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_family(family)
                            .text_color(theme.muted_foreground)
                            .child(sample),
                    ),
            )
            .child(
                crate::overlay::footer().child(
                    Button::new("font-preview-close")
                        .outline()
                        .label(i18n::t("common.close"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.font_preview = None;
                            cx.notify();
                        })),
                ),
            );
        crate::overlay::mount("font-preview", &theme, panel)
    }

    /// 顶部的状态提示条：有 note 才出现，可点掉。
    pub(crate) fn notice(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let note = self.note.clone().unwrap_or_default();
        let has = self.note.is_some();
        h_flex()
            .when(has, |el| {
                el.gap_2()
                    .px_3()
                    .py_2()
                    .mb_3()
                    .rounded_md()
                    .bg(theme.muted)
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(Icon::new(IconName::Info).small())
                    .child(div().flex_1().child(note))
                    .child(
                        Button::new("notice-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.note = None;
                                cx.notify();
                            })),
                    )
            })
            .when(!has, |el| el)
    }
}

fn thumb_range(top: usize, height: f32, len: usize) -> std::ops::Range<usize> {
    let count = (height / crate::pages::mods::MOD_ROW_H_BASE).ceil() as usize;
    let top = top.min(len);
    top.saturating_sub(4)..(top + count.max(8) + 4).min(len)
}

/// 滚轮事件只通知当前视图，避免滚动导致窗口装饰全部失效。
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
        if self.page == Page::LangParser {
            self.refresh_lang_parser_cache(window, cx);
        }
        #[cfg(feature = "swf")]
        if self.page == Page::Swf {
            let _ = self.ensure_swf(window, cx);
        }
        let theme = cx.theme().clone();
        let p_chrome = crate::theme::palette(self.skin, self.cfg.theme != "light");
        // 预览浮层要盖在整个界面上，所以画在根容器的绝对定位层里
        let overlay = if self.preview.is_some() {
            Some(self.preview_overlay(cx).into_any_element())
        } else {
            None
        };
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
                    this.mod_tools_handle_drop(paths.paths().to_vec(), window, cx);
                    return;
                }
                if this.page == Page::LangParser {
                    this.lang_parser_handle_drop(paths.paths().to_vec(), window, cx);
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
            .when_some(overlay, |el, o| el.child(o))
            .when(self.target_menu_open, |el| {
                el.child(self.overlay_target_menu(cx))
            })
            .when(self.picker_open, |el| {
                el.child(self.overlay_hsv_picker(window, cx))
            })
            .when(self.pending_font.is_some(), |el| {
                el.child(self.font_choice_overlay(cx))
            })
            // 弹窗按优先级：选择游戏目录 > 首启门 > 确认类 > 更新提示 > 退出确认
            .when(self.choose_open, |el| {
                el.child(self.overlay_choose_target(cx))
            })
            .when(self.gate.open, |el| el.child(self.overlay_gate(window, cx)))
            .when(self.game_ask.is_some(), |el| el.child(self.overlay_game_ask(cx)))
            .when(self.game_run.is_some(), |el| el.child(self.overlay_game_run(cx)))
            .when(self.update_wait.is_some(), |el| {
                el.child(self.overlay_game_wait(cx))
            })
            .when(self.confirm.is_some(), |el| el.child(self.overlay_confirm(cx)))
            .when(self.update_ask.is_some(), |el| el.child(self.overlay_update(cx)))
            // 模组配置编辑器/管理器：盖在确认类之上（web 里二者是 mods 页内 modal）
            .when(self.cfg_edit.is_some(), |el| {
                el.child(self.overlay_cfg_edit(window, cx))
            })
            .when(self.cfg_mgr_open, |el| el.child(self.overlay_cfg_manager(cx)))
            .when(self.diag_open, |el| el.child(self.overlay_diag_log(cx)))
            .when(self.log_open, |el| el.child(self.overlay_log(cx)))
            .when(self.quit_open, |el| el.child(self.overlay_quit(cx)))
            .when(self.font_preview.is_some(), |el| {
                el.child(self.overlay_font_preview(cx))
            })
    }
}

// ===================== 诊断日志查看器 =====================

/// 日志可视区高度（px）。
const DIAG_VIEW_H: f32 = 430.;
/// 日志高亮语言名（对应 LogHighlighter）。
const LOG_LANG: &str = "trovepal-log";

/// 只读日志编辑器的高亮器：按行首的 `[ERROR]` / `[WARN]` / `[DEBUG]` 着色。
///
/// Base 的编辑器把「语法高亮」抽象成 [`InputHighlighter`]：应用给出有序、
/// 覆盖请求区间的样式段即可，不需要 tree-sitter。日志是纯文本，所以这里按行
/// 扫描标签，整行套一个前景色；选中、行号、只读都由编辑器自己负责。
struct LogHighlighter {
    text: String,
    error: gpui_kit::Hsla,
    warn: gpui_kit::Hsla,
    info: gpui_kit::Hsla,
    debug: gpui_kit::Hsla,
}

impl LogHighlighter {
    fn new(
        error: gpui_kit::Hsla,
        warn: gpui_kit::Hsla,
        info: gpui_kit::Hsla,
        debug: gpui_kit::Hsla,
    ) -> Self {
        Self {
            text: String::new(),
            error,
            warn,
            info,
            debug,
        }
    }

    fn style_for(&self, level: u8) -> gpui_kit::HighlightStyle {
        // ERROR 加粗 + 红、WARN 琥珀、DEBUG 灰；INFO 用正文色。
        let (color, weight) = match level {
            2 => (self.error, Some(gpui_kit::FontWeight(600.0))),
            1 => (self.warn, Some(gpui_kit::FontWeight(550.0))),
            3 => (self.debug, None),
            _ => (self.info, None),
        };
        gpui_kit::HighlightStyle {
            color: Some(color),
            font_weight: weight,
            ..Default::default()
        }
    }
}

/// 行级别：2=ERROR、1=WARN、3=DEBUG、0=其它（INFO）。
fn log_line_level(line: &str) -> u8 {
    if line.contains("[ERROR]") {
        2
    } else if line.contains("[WARN]") {
        1
    } else if line.contains("[DEBUG]") {
        3
    } else {
        0
    }
}

impl gpui_kit::base::input::InputHighlighter for LogHighlighter {
    fn language(&self) -> gpui_kit::SharedString {
        gpui_kit::SharedString::from(LOG_LANG)
    }

    fn update(
        &mut self,
        _edit: Option<gpui_kit::base::input::InputEdit>,
        text: &ropey::Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<gpui_kit::base::input::EditorState>,
    ) {
        // 只读查看器只在刷新时整篇替换，保留一份字符串即可（按字节区间着色）。
        self.text = text.to_string();
    }

    fn styles(
        &self,
        range: &std::ops::Range<usize>,
        _resolver: &dyn gpui_kit::base::input::HighlightStyleResolver,
    ) -> Vec<(std::ops::Range<usize>, gpui_kit::HighlightStyle)> {
        let bytes = self.text.as_bytes();
        let len = bytes.len();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return Vec::new();
        }
        // 回退到包含 start 的行首（区间可能从行中间开始）。
        let mut line_start = start;
        while line_start > 0 && bytes[line_start - 1] != b'\n' {
            line_start -= 1;
        }
        let mut out = Vec::new();
        let mut cursor = start;
        let mut pos = line_start;
        while pos < end {
            let line_end = bytes[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map(|i| pos + i + 1)
                .unwrap_or(len);
            let seg_start = pos.max(start);
            let seg_end = line_end.min(end);
            if seg_start < seg_end {
                if cursor < seg_start {
                    out.push((cursor..seg_start, gpui_kit::HighlightStyle::default()));
                }
                // 级别按整行判断（首行即使从中间截取也读整行）。
                let full = &self.text[pos..line_end];
                let level = log_line_level(full);
                out.push((seg_start..seg_end, self.style_for(level)));
                cursor = seg_end;
            }
            pos = line_end;
        }
        if cursor < end {
            out.push((cursor..end, gpui_kit::HighlightStyle::default()));
        }
        out
    }

    fn fold_ranges(
        &self,
        _text: &ropey::Rope,
    ) -> Vec<gpui_kit::base::input::FoldRange> {
        Vec::new()
    }
}

#[cfg(test)]
mod toggle_tests {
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
