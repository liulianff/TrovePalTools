//! 底层基础设施：数据目录、配置、日志、国际化、Win32 原生能力与托盘。

pub mod appdata;
pub mod config;
pub mod diag;
pub mod dialog;
pub mod i18n;
pub mod native;
pub mod nav;
#[cfg(windows)]
pub mod tray;
pub mod util;
