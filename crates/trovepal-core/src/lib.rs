//! TrovePal Tools 的域核心。
//!
//! 这一层不依赖任何 UI 框架（既没有 tauri 也没有 gpui），只做文件、网络、
//! 解析与状态计算。它由 `tauri-app/src-tauri/src` 原样抽出：22 个模块之间
//! 只通过 `crate::<module>` 互相引用，唯一的 tauri 耦合点 `selfupdate` 没有搬，
//! 字体自更新改为在 UI 层调 [`updater`] 的下载接口。
//!
//! 分层约定：`appdata` / `util` / `native` 是最底层（路径、Win32、注册表），
//! 其上依次是 `config` → `game*` → `tmod` / `modconfig` → `updater`。

pub mod appdata;
pub mod captcha_proxy;
pub mod client;
pub mod config;
pub mod desktop_auth;
pub mod diag;
pub mod dialog;
pub mod endpoints;
pub mod feedback;
pub mod feedback_api;
pub mod game;
pub mod game_binfab;
pub mod game_font;
pub mod game_legacy;
pub mod game_tfa;
pub mod game_ttfname;
pub mod gamedir;
pub mod hosts;
pub mod i18n;
pub mod launch;
pub mod launch_diag;
pub mod legacy_migrate;
pub mod modcatalog;
pub mod modconfig;
pub mod modimport;
pub mod mods;
pub mod modwatch;
pub mod native;
pub mod nav;
pub mod selfmigrate;
pub mod selfupdate;
pub mod service;
pub mod speedtest;
pub mod target_write_lock;
pub mod tmod;
#[cfg(windows)]
pub mod tray;
pub mod update_helper;
pub mod updater;
pub mod usage;
pub mod util;

/// 应用图标（多尺寸 ico，托盘/窗口/任务栏共用；对应 mygo 的 assets）。
pub const APP_ICON: &[u8] = include_bytes!("../assets/app.ico");
