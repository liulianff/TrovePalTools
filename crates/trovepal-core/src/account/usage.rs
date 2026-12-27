//! 匿名使用统计（TrovePal Tools 心跳）。
//!
//! 启动后静默上报一次：随机 installId + 应用版本 + 平台，24 小时内不重复。
//! 服务端落 `ClientInstalls` / `ClientInstallDailyActives` 两张表，管理端
//! `GET /api/stats/app-usage` 出「装机总量 / 日活 / 月活 / 版本分布」。
//!
//! 隐私边界：只发这三样，不含账号、游戏路径、模组清单、机器码或 IP（IP 只用于
//! 服务端限流，不入库）；`install.id` 是本机随机 GUID，不含任何硬件信息。
//! 设置 → 数据 → 「匿名使用统计」关掉后本模块直接返回，不再发任何请求。
//!
//! 线路策略：不触发测速（统计是后台小事，不值得为它多打 512 KB），沿用
//! endpoints 的粘性顺序；传输层失败才换另一条线路重试一次。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::RngCore;

use crate::{appdata, config, diag, endpoints};

/// 成功上报后的静默期：同一天多次启动只算一次。
const REPORT_INTERVAL_SECS: u64 = 24 * 60 * 60;
const HEARTBEAT_PATH: &str = "/api/public/app/heartbeat";
/// 服务端 Platform 列只做展示，固定值即可；跨平台时再细分。
const PLATFORM: &str = "windows";

/// `install.id` 落在用户数据目录（`%LOCALAPPDATA%\TrovePalTools\install.id`）。
pub fn install_id_path() -> PathBuf {
    appdata::dir().join("install.id")
}

/// 只认 32 位小写十六进制（GUID "N"）；服务端用同一条正则兜底。
pub fn is_valid_install_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// 读取既有 ID，缺失/损坏则生成并落盘（目录由调用方保证存在）。
pub fn install_id_in(dir: &Path) -> std::io::Result<String> {
    let path = dir.join("install.id");
    if let Ok(text) = fs::read_to_string(&path) {
        let id = text.trim().to_string();
        if is_valid_install_id(&id) {
            return Ok(id);
        }
        // 被手工改坏/半截写入：直接重生成，旧值不保留（旧的也归并不到一起了）
        diag::warn(
            "usage",
            format!("install.id 无效，重新生成 path={}", path.display()),
        );
    }
    let mut buf = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut buf);
    let id = hex::encode(buf);
    fs::create_dir_all(dir)?;
    fs::write(&path, &id)?;
    Ok(id)
}

/// 当前机器的安装 ID；数据目录不可写时返回 None（本次不上报）。
pub fn install_id() -> Option<String> {
    let dir = appdata::ensure().ok()?;
    install_id_in(&dir).ok()
}

/// 距上次成功上报是否已满 24 小时。`last=None`（从未上报）为 true。
pub fn should_report(last_reported_at: Option<u64>, now: u64) -> bool {
    match last_reported_at {
        None => true,
        Some(last) => now.saturating_sub(last) >= REPORT_INTERVAL_SECS,
    }
}

/// 距上次成功上报是否已满 24 小时，或应用版本号已变化。
pub fn should_report_for_version(
    last_reported_at: Option<u64>,
    last_version: Option<&str>,
    current_version: &str,
    now: u64,
) -> bool {
    if last_version != Some(current_version) {
        return true;
    }
    should_report(last_reported_at, now)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn stamp_path() -> PathBuf {
    appdata::dir().join("usage.stamp")
}

/// 解析 `usage.stamp`：兼容旧格式 `<timestamp>` 与新格式 `<timestamp>|<version>`。
fn parse_stamp(raw: &str) -> (Option<u64>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    if let Some((ts_str, ver)) = trimmed.split_once('|') {
        let ts = ts_str.trim().parse::<u64>().ok();
        let ver = ver.trim();
        let ver_opt = if ver.is_empty() {
            None
        } else {
            Some(ver.to_string())
        };
        return (ts, ver_opt);
    }
    (trimmed.parse::<u64>().ok(), None)
}

fn read_stamp() -> (Option<u64>, Option<String>) {
    match fs::read_to_string(stamp_path()) {
        Ok(text) => parse_stamp(&text),
        Err(_) => (None, None),
    }
}

fn write_stamp(now: u64, version: &str) {
    let _ = fs::write(stamp_path(), format!("{now}|{version}"));
}

/// 启动后调用：开关关着 / 24 小时内同版本已报过 / 数据目录不可写时静默跳过。
/// 版本号变化时绕过 24 小时节流立即上报一次，确保后台版本分布及时更新。
/// 任何失败都只记日志，绝不弹窗、不阻塞启动。
pub fn report_once(cfg: &config::Config) {
    if !cfg.report_usage {
        return;
    }
    let now = now_secs();
    let current_version = crate::service::APP_VERSION;
    let (last_ts, last_ver) = read_stamp();
    if !should_report_for_version(last_ts, last_ver.as_deref(), current_version, now) {
        return;
    }
    let Some(install_id) = install_id() else {
        return;
    };

    let key = endpoints::normalize(&cfg.backend_url);
    let bases = endpoints::candidates(&key);
    if bases.is_empty() {
        return;
    }
    let body = serde_json::json!({
        "installId": install_id,
        "version": crate::service::APP_VERSION,
        "platform": PLATFORM,
    })
    .to_string();

    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            diag::debug("usage", format!("创建统计客户端失败：{e}"));
            return;
        }
    };

    for idx in endpoints::try_order(&key, bases.len()) {
        let base = endpoints::at(&bases, idx);
        let url = format!("{base}{HEARTBEAT_PATH}");
        let resp = match client
            .post(&url)
            .header("Origin", &base)
            .header("Content-Type", "application/json")
            .body(body.clone())
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                diag::debug("usage", format!("心跳在 {base} 失败：{e}"));
                endpoints::invalidate_speed(&key);
                continue;
            }
        };
        let status = resp.status();
        if status.is_success() {
            endpoints::remember(&key, idx);
            write_stamp(now, current_version);
            diag::note(
                "usage",
                format!("已上报匿名使用统计 version={}", crate::service::APP_VERSION),
            );
            return;
        }
        // 400/403/429 这类业务错误换线路也没用，直接放弃本次
        diag::warn(
            "usage",
            format!("心跳返回 HTTP {}，本次放弃", status.as_u16()),
        );
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-usage-{tag}-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn install_id_is_32_lower_hex_and_persists() {
        let dir = temp_dir("id");
        let first = install_id_in(&dir).expect("生成安装 ID 失败");
        assert!(is_valid_install_id(&first), "ID 形状不对: {first}");
        let second = install_id_in(&dir).expect("读取安装 ID 失败");
        assert_eq!(first, second, "同一目录两次读取必须稳定");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_install_id_is_regenerated() {
        let dir = temp_dir("bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("install.id"), "not-a-guid").unwrap();
        let id = install_id_in(&dir).unwrap();
        assert!(is_valid_install_id(&id));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_id_rejects_wrong_shapes() {
        assert!(!is_valid_install_id(""));
        assert!(!is_valid_install_id("0123456789ABCDEF0123456789ABCDEF"));
        assert!(!is_valid_install_id("0123456789abcdef0123456789abcde"));
        assert!(is_valid_install_id("0123456789abcdef0123456789abcdef"));
    }

    #[test]
    fn report_window_is_24h() {
        assert!(should_report(None, 1_000));
        assert!(!should_report(
            Some(1_000),
            1_000 + REPORT_INTERVAL_SECS - 1
        ));
        assert!(should_report(Some(1_000), 1_000 + REPORT_INTERVAL_SECS));
        // 本机时钟回拨：差值按 0 处理，不当成「从没报过」
        assert!(!should_report(Some(2_000), 1_000));
    }

    #[test]
    fn report_triggers_immediately_on_version_change() {
        assert_eq!(parse_stamp("12345"), (Some(12345), None));
        assert_eq!(
            parse_stamp("12345|1.0.7\n"),
            (Some(12345), Some("1.0.7".to_string()))
        );
        // 版本号变化：即使距上次上报不到 24 小时也立即上报
        assert!(should_report_for_version(
            Some(1_000),
            Some("1.0.7"),
            "1.0.8",
            1_010
        ));
        // 旧格式 stamp（无版本号）：升级后立即上报一次
        assert!(should_report_for_version(Some(1_000), None, "1.0.8", 1_010));
        // 同版本且未满 24 小时：节流跳过
        assert!(!should_report_for_version(
            Some(1_000),
            Some("1.0.8"),
            "1.0.8",
            1_000 + REPORT_INTERVAL_SECS - 1
        ));
        // 同版本且满 24 小时：正常上报
        assert!(should_report_for_version(
            Some(1_000),
            Some("1.0.8"),
            "1.0.8",
            1_000 + REPORT_INTERVAL_SECS
        ));
    }
}
