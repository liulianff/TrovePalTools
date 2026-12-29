//! 共享阻塞 HTTP 客户端池。
//!
//! 避免各模块每次请求重复构建 `reqwest::blocking::Client`（重复创建连接池、
//! 加载根证书及内部异步运行时）。需要绑定特定目标 IP（`.resolve()`）的
//! 探测逻辑不走此处，继续在调用方按需构造。

use std::sync::OnceLock;
use std::time::Duration;

fn build_client(
    label: &str,
    timeout: Duration,
    connect_timeout: Duration,
    no_redirect: bool,
) -> Result<reqwest::blocking::Client, String> {
    let mut b = reqwest::blocking::Client::builder()
        .timeout(timeout)
        .connect_timeout(connect_timeout);
    if no_redirect {
        b = b.redirect(reqwest::redirect::Policy::none());
    }
    b.build().map_err(|e| {
        crate::diag::error("http", format!("创建 {label} HTTP 客户端失败 error={e}"));
        format!("创建 HTTP 客户端失败: {e}")
    })
}

/// 常规 API 请求客户端（30s 总超时，15s 连接超时）。
pub fn api() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = build_client("api", Duration::from_secs(30), Duration::from_secs(15), false)?;
    Ok(CLIENT.get_or_init(|| c))
}

/// 大文件下载客户端（300s 总超时，15s 连接超时）。
pub fn download() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = build_client(
        "download",
        Duration::from_secs(300),
        Duration::from_secs(15),
        false,
    )?;
    Ok(CLIENT.get_or_init(|| c))
}

/// 轻量探测/统计客户端（10s 总超时，5s 连接超时）。
pub fn probe() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = build_client("probe", Duration::from_secs(10), Duration::from_secs(5), false)?;
    Ok(CLIENT.get_or_init(|| c))
}

/// 禁止重定向的客户端（10s 总超时，5s 连接超时；如头像抓取）。
pub fn no_redirect() -> Result<&'static reqwest::blocking::Client, String> {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let c = build_client(
        "no_redirect",
        Duration::from_secs(10),
        Duration::from_secs(5),
        true,
    )?;
    Ok(CLIENT.get_or_init(|| c))
}
