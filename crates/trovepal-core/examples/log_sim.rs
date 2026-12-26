//! 日志/网络链路手动烟测（不启动 GUI，不抢真实实例）。
//!
//! 用途：在本机验证「启动环境头、网络失败归类、net-diag、汉化更新失败日志」是否正常落盘，
//! 同时不碰 `%LOCALAPPDATA%\TrovePalTools`。
//!
//! ```text
//! # 隔离数据目录 + 不可达后端，观察失败日志
//! $env:TROVEPAL_DATA_ROOT="D:\tmp\trovepal-sim"
//! $env:TROVEPAL_LOG="debug"
//! cargo run -p trovepal-core --example log_sim -- https://trovepal-sim.invalid
//!
//! # 走真实后端，观察成功链路
//! cargo run -p trovepal-core --example log_sim
//! ```
//!
//! 参数：第一个参数是后端地址（默认 https://fallback.example.com）。
//! 输出：stdout 打印每一步结果；日志文件路径见最后一行的 `log =>`。

use trovepal_core::updater::RunMode;
use trovepal_core::{client::Client, diag, service::Service};

fn main() {
    // 模拟真实启动：先装崩溃钩子，再写启动头（版本、pid、路径、代理等）。
    diag::install_panic_hook();
    diag::session_start(trovepal_core::service::APP_VERSION);

    let base = std::env::args()
        .nth(1)
        .unwrap_or_else(|| trovepal_core::endpoints::FALLBACK.to_string());

    // 1) 裸客户端：只验证会话建立 / 版本查询的失败归类。
    println!("[1] Client::get_info base={base}");
    let client = Client::new(&base);
    match client.get_info("zh-Hans") {
        Ok(info) => println!(
            "    ok version={} available={}",
            info.version, info.available
        ),
        Err(e) => println!("    err {e}"),
    }

    // 2) 走 Service 完整一次 Check（读隔离配置、探测游戏目录、跑更新流程）。
    //    互斥名加进程号，避免和用户正在运行的正式实例/其他烟测互相顶掉。
    std::env::set_var(
        "TROVEPAL_SINGLE_INSTANCE",
        format!("Global\\TrovePalTools_SIM_{}", std::process::id()),
    );
    println!("[2] Service::bootstrap + run_once(Check)");
    match Service::bootstrap() {
        Ok(svc) => {
            let cfg = svc.config();
            println!(
                "    target={} lang={} backend={}",
                cfg.active_target, cfg.language, cfg.backend_url
            );
            let outcome = svc.run_once(RunMode::Check);
            println!(
                "    outcome kind={} detail={}",
                outcome.kind, outcome.detail
            );
        }
        Err(e) => println!("    bootstrap err: {e}"),
    }

    // 3) 下载失败：验证 [download] 的字节数/目标路径日志（HTTP 不通或 404 都行）。
    println!("[3] Client::download（故意失败）");
    let tmp = std::env::temp_dir().join("trovepal-log-sim-download.tfa");
    match client.download(
        &format!("{}/__log_sim_missing__.tfa", base.trim_end_matches('/')),
        &tmp,
        0,
        None,
    ) {
        Ok(sha) => println!("    ok sha={sha}"),
        Err(e) => println!("    err {e}"),
    }
    let _ = std::fs::remove_file(&tmp);

    // 4) 模组下载失败：非法 ID / 不支持的格式会在联网前被拒绝，验证 [mod-download]。
    println!("[4] modcatalog::download_to_temp（本地校验失败）");
    let bad_id = trovepal_core::modcatalog::CatalogFile {
        file_id: "12106".to_string(),
        format: "tmod".to_string(),
        ..Default::default()
    };
    match trovepal_core::modcatalog::download_to_temp("not-a-number", &bad_id) {
        Ok(p) => println!("    ok path={}", p.display()),
        Err(e) => println!("    err {e}"),
    }
    let bad_format = trovepal_core::modcatalog::CatalogFile {
        file_id: "12106".to_string(),
        format: "rar".to_string(),
        ..Default::default()
    };
    match trovepal_core::modcatalog::download_to_temp("9504", &bad_format) {
        Ok(p) => println!("    ok path={}", p.display()),
        Err(e) => println!("    err {e}"),
    }

    // 5) 读取日志尾部：与程序内查看器共用 diag::tail，验证数据源可读。
    if std::env::var("TROVEPAL_SIM_LOG_TAIL").as_deref() == Ok("1") {
        let lines = diag::tail(5);
        println!("[5] diag::tail(5) -> {} 行", lines.len());
        for line in lines {
            println!("    {line}");
        }
    }

    // 6) 崩溃日志：TROVEPAL_SIM_PANIC=1 时故意 panic，验证 [panic] 是否落盘。
    if std::env::var("TROVEPAL_SIM_PANIC").as_deref() == Ok("1") {
        println!("[6] 触发模拟 panic");
        panic!("log_sim: 模拟崩溃，用于验证 panic 钩子");
    }

    println!("log => {}", diag::path().display());
}
