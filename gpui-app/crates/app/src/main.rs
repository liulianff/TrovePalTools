//! GPUI Kit 版入口：装配主题、窗口与根视图。
//!
//! 域逻辑全部来自 `trovepal-core`（由 tauri 版的 22 个模块原样抽出），
//! 这一层只负责窗口、视图与用户操作。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// 启动时刻(临时启动分段计时用,TROVEPAL_BOOT_LOG=1 输出)
pub static BOOT_T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

mod assets;
mod color_wheel;
mod ini_highlighter;
#[cfg(feature = "swf")]
mod swf;
mod overlay;
mod pages;
mod prompts;
mod shell;
mod shared_ui;
mod theme;
mod thumbs;
mod views;
mod widgets;

use std::sync::Arc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    TitlebarOptions, Window, WindowBounds, WindowOptions, div, px, size,
};
use trovepal_core::service::Service;

/// 启动失败时的兜底视图：给出可读原因，而不是静默退出。
struct Fatal {
    message: SharedString,
}

/// 配置摘要只保留后端地址的协议、主机与路径。
fn log_backend_url(raw: &str) -> String {
    let without_query = raw.split(['?', '#']).next().unwrap_or(raw);
    let Some((scheme, rest)) = without_query.split_once("://") else {
        return "未解析".to_string();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{}", &rest[authority_end..])
}

impl Render for Fatal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .gap_2()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child("TrovePal Tools 启动失败")
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(self.message.clone()),
            )
    }
}

fn main() {
    #[cfg(feature="swf")]
    if std::env::args_os().nth(1).as_deref()==Some(std::ffi::OsStr::new("--iggy-worker")){
        if let Err(error)=iggy_preview::embedded::run(){
            println!("@@{}",serde_json::json!({"event":"error","error":error.to_string()}));
            std::process::exit(1);
        }
        return;
    }
    // hosts 加速辅助进程：UAC 拉起后只写/删 hosts，不进入 GUI
    if let Some(action) = trovepal_core::hosts::parse_helper_args() {
        trovepal_core::hosts::run_helper(action);
    }
    // 网站验证码反代辅助进程：常驻 127.0.0.1:443 + 管理当前用户根证书
    if let Some(mode) = trovepal_core::captcha_proxy::parse_helper_args() {
        trovepal_core::captcha_proxy::run_helper(mode);
    }
    // ETW 启动抓拍辅助进程：UAC 拉起后动态抓拍事件写入临时 JSON 即退出，不进入 GUI
    if let Some((secs, out, stop)) = trovepal_core::launch_diag::parse_etw_helper_args() {
        trovepal_core::launch_diag::run_etw_helper(secs, &out, stop.as_deref());
    }
    // 冲突驱动停用/恢复辅助进程：UAC 拉起后仅操作白名单驱动并写回结果 JSON，不进入 GUI
    if let Some(args) = trovepal_core::launch_diag::parse_driver_helper_args() {
        trovepal_core::launch_diag::run_driver_helper(&args);
    }
    // 自更新辅助进程：不带 GUI，等父进程退出后替换 exe 并重启
    if let Some(args) = trovepal_core::update_helper::parse_args() {
        trovepal_core::update_helper::run(&args);
    }
    // 首跑自迁移辅助进程：跑 Setup(/S)→ 拉起新装的正式版(失败回拉旧目录 exe)
    if let Some(args) = trovepal_core::selfmigrate::parse_migrate_args() {
        trovepal_core::selfmigrate::run_helper(&args);
    }
    trovepal_core::update_helper::cleanup_stale_copies();

    trovepal_core::diag::install_panic_hook();
    trovepal_core::diag::session_start(trovepal_core::service::APP_VERSION);

    // 单实例：第二个实例只把导航目标交给第一个，然后自己退出
    let argv: Vec<String> = std::env::args().skip(1).collect();
    // 对齐 mygo：--tray 启动（开机自启路径）先只出托盘，不弹窗口
    let start_tray = argv.iter().any(|a| a == "--tray");
    let page = trovepal_core::nav::page_from_args(&argv);
    let auth_cb = trovepal_core::nav::auth_callback_from_args(&argv);
    if !trovepal_core::native::acquire_single_instance(trovepal_core::nav::INSTANCE_MUTEX) {
        if let Some(cb) = &auth_cb {
            if let Err(e) = trovepal_core::nav::handoff_auth_callback(cb) {
                trovepal_core::diag::warn("nav", format!("auth handoff failed: {e}"));
            }
        } else if let Err(e) = trovepal_core::nav::handoff(page.as_deref()) {
            trovepal_core::diag::warn("nav", format!("handoff failed: {e}"));
        }
        trovepal_core::native::allow_any_foreground();
        trovepal_core::tray::show_main_window();
        return;
    }
    // 命令行指定的页面复用 TROVEPAL_START 这条既有通道
    if let Some(p) = page {
        std::env::set_var("TROVEPAL_START", p);
    } else if auth_cb.is_some() {
        std::env::set_var("TROVEPAL_START", "feedback");
    }
    // 注册 trovepal:// 协议（失败不影响启动）
    if !cfg!(debug_assertions) || !argv.iter().any(|arg|arg=="--swf-file") {
        if let Err(e) = trovepal_core::nav::register_protocol() {
            trovepal_core::diag::warn("nav", format!("register_protocol failed: {e}"));
        }
    }

    gpui_kit::application()
        .with_assets(assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            // 临时:启动分段计时(TROVEPAL_BOOT_LOG=1 时输出到 stderr)
            let boot_t0 = std::time::Instant::now();
            BOOT_T0.get_or_init(|| boot_t0);
            let boot_log = std::env::var("TROVEPAL_BOOT_LOG").as_deref() == Ok("1");

            let boot = Service::bootstrap();
            let (dark, motion) = match &boot {
                Ok(svc) => (svc.config().theme != "light", svc.config().animations),
                Err(_) => (true, true),
            };
            theme::set_motion(motion);
            // 先按 Monolith 色板与用户自定义偏好覆盖框架主题，再开窗
            let prefs = theme::load_prefs();
            theme::apply_prefs(cx, &prefs, dark);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1160.), px(730.)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("TrovePal Tools".into()),
                    // true = GPUI 不画系统标题栏（去掉 WS_CAPTION），由 shell 的自绘标题栏接管
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                // 对齐 mygo(main.go):1160×730,最小同尺寸
                window_min_size: Some(size(px(1160.), px(730.))),
                show: !start_tray,
                focus: !start_tray,
                ..Default::default()
            };

            match boot {
                Ok(svc) => {
                    svc.sync_autostart_on_startup();
                    let svc = Arc::new(svc);
                    let warm = Arc::clone(&svc);
                    let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                        cx.new(|cx| shell::Desktop::new(svc, window, cx))
                    });
                    cx.spawn(async move |_| {
                        opened.await.expect("创建主窗口失败");
                        trovepal_core::tray::set_main_window_icon(trovepal_core::APP_ICON);
                        // 窗口已经可见，再补做会扫目录的启动工作
                        if boot_log { eprintln!("[boot] bootstrap+theme+window-open: {:?}", boot_t0.elapsed()); }
                        std::thread::spawn(move || {
                            let cfg = warm.config();
                            let game_dir = warm.game_dir().unwrap_or_else(|_| "未解析".to_string());
                            trovepal_core::diag::info(
                                "config",
                                format!(
                                    "active_target={} language={} backend_url={} download_path={} custom_live_empty={} custom_pts_empty={} game_dir={}",
                                    cfg.active_target,
                                    cfg.language,
                                    log_backend_url(&cfg.backend_url),
                                    cfg.download_path,
                                    cfg.custom_live.is_empty(),
                                    cfg.custom_pts.is_empty(),
                                    game_dir,
                                ),
                            );
                            let t = std::time::Instant::now();
                            warm.warm_up();
                            if boot_log { eprintln!("[boot] warm_up: {:?}", t.elapsed()); }
                            // 匿名使用统计：每次启动最多一次、失败静默，放在 warm_up 之后，
                            // 不占启动关键路径（见 trovepal_core::usage）
                            trovepal_core::usage::report_once(&cfg);
                        });
                    })
                    .detach();
                }
                Err(e) => {
                    trovepal_core::diag::error("bootstrap", &e);
                    let opened = gpui_kit::open_window(options, cx, move |_, cx| {
                        cx.new(|_| Fatal {
                            message: e.clone().into(),
                        })
                    });
                    cx.spawn(async move |_| {
                        opened.await.expect("创建错误窗口失败");
                        trovepal_core::tray::set_main_window_icon(trovepal_core::APP_ICON);
                    })
                    .detach();
                }
            }
        });
}

#[cfg(test)]
mod vendor_patch_tests;
