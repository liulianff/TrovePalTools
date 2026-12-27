//! 桌面端与网页演示共用的纯展示视图层。
//!
//! 约束：本模块只依赖 `gpui_kit`、`theme`、`widgets`、`shared_ui`，
//! 禁止引入 `trovepal_core`、`i18n`、`AppShell`、`ModDemo` 或任何 I/O。

pub(crate) mod about;
pub(crate) mod settings;
