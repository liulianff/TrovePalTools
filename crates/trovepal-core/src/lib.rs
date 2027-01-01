//! TrovePal Tools 的域核心。
//!
//! 这一层不依赖任何 UI 框架（既没有 tauri 也没有 gpui），只做文件、网络、
//! 解析与状态计算。
//!
//! 目录按职责分为 6 个域模块（顶部保留扁平 `pub use` 以兼容现有 `trovepal_core::<mod>` 路径）：
//! - [`platform`]：数据目录、配置、日志、国际化、Win32 原生能力、托盘与通用工具
//! - [`games`]：游戏目录探测、语言/字体、tfa/binfab/ttf 解析、启动与反作弊自检
//! - [`modding`]：`.tmod` 解析打包、模组扫描、目录、配置、导入与监听
//! - [`network`]：后端协议客户端、线路切换/测速、hosts 加速与验证码反代
//! - [`update`]：汉化包更新、应用内自更新、辅助进程与旧版迁移
//! - [`account`]：桌面端 PKCE 授权、问题反馈与匿名使用统计
//! - [`service`]：对外服务门面

pub mod account;
pub mod games;
pub mod modding;
pub mod network;
pub mod platform;
pub mod service;
pub mod update;

// 扁平重导出：保持现有 `trovepal_core::<module>` 与 `crate::<module>` 引用全部兼容。
pub use account::{desktop_auth, feedback, feedback_api, usage};
pub use games::{
    game, game_binfab, game_font, game_legacy, game_tfa, game_ttfname, gamedir, launch,
    launch_diag, target_write_lock,
};
pub use modding::{modcatalog, modconfig, modimport, mods, modwatch, sim_pack, tmod};
pub use network::{captcha_proxy, client, endpoints, hosts, speedtest};
#[cfg(windows)]
pub use platform::tray;
pub use platform::{appdata, config, diag, dialog, i18n, native, nav, util};
pub use update::{changelog, legacy_migrate, selfmigrate, selfupdate, update_helper, updater};

/// 应用图标（多尺寸 ico，托盘/窗口/任务栏共用；对应 mygo 的 assets）。
pub const APP_ICON: &[u8] = include_bytes!("../assets/app.ico");
