//! 自更新链路连通性自检(默认忽略;只读公开端点,不下载不安装)。
//!
//! 先本地起后端(Backend 目录 `dotnet run`,默认 5220),downloads/tools 里放好
//! 带双签名(.sig + .minisig)的 `TrovePalTools-windows-amd64-<ver>.exe`,再跑:
//!
//! ```text
//! cargo test -p trovepal-core --test live_check -- --ignored
//! ```
//!
//! 服务器无制品时测试也通过(断言「检查不报错」而非「必有更新」)。

use trovepal_core::selfupdate;

#[test]
#[ignore = "需本地后端;用 `cargo test -p trovepal-core --test live_check -- --ignored` 显式运行"]
fn live_check_against_local_backend() {
    let base =
        std::env::var("TROVEPAL_BASE").unwrap_or_else(|_| "http://localhost:5220".to_string());
    let upd = selfupdate::check(&base, "0.0.1").expect("检查更新不应报错");
    match upd {
        Some(u) => {
            assert!(!u.version.is_empty());
            assert!(!u.signature.is_empty(), "minisign 签名应随清单下发");
            assert!(
                u.url.contains("/api/public/app/binary/download"),
                "下载地址应是统一 binary 通道: {}",
                u.url
            );
            println!(
                "live update: v{} {} ({} bytes)",
                u.version, u.file_name, u.size
            );
        }
        None => println!("live check: 无可用更新(服务器无双签名制品)"),
    }
}
