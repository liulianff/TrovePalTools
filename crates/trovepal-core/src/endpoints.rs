//! 后端线路（域名）选择与线路级失败切换。
//!
//! 线上主线路（`TROVEPAL_PRIMARY_URL`）与备用线路（`TROVEPAL_FALLBACK_URL`）
//! 指向同一后端，但不同网络环境下连通状态各不相同：一条线路
//! 连不上或超时时，另一条往往还能用。默认先连主线路，失败再回落备用线路。
//!
//! 判定边界（故意收窄）：
//! - **切线路**：传输层失败（DNS / 连接 / 超时 / TLS / 读响应体），或网关
//!   `502/503/504`——这些换一条线路确实可能变好；
//! - **不切**：`401/403/429/500` 等业务或后端错误，换线路不会变好，而且把限流
//!   当线路故障会放大请求量。
//!
//! 粘性：进程内记住上次成功的线路，后续请求优先走它（避免每次先付一次超时）；
//! 重启后重新从主线路起。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 主线路（构建时通过环境变量 `TROVEPAL_PRIMARY_URL` 注入；未配置时为空，不自动连接远端）
pub const PRIMARY: &str = match option_env!("TROVEPAL_PRIMARY_URL") {
    Some(v) => v,
    None => "",
};
/// 备用线路（构建时通过环境变量 `TROVEPAL_FALLBACK_URL` 注入；未配置时为空）
pub const FALLBACK: &str = match option_env!("TROVEPAL_FALLBACK_URL") {
    Some(v) => v,
    None => "",
};

/// 未配置任何后端地址时的统一提示文案
pub fn not_configured_err() -> String {
    "未配置后端服务地址（构建时未设置 TROVEPAL_PRIMARY_URL / TROVEPAL_FALLBACK_URL，且配置中未指定自定义 backend_url）".to_string()
}

/// 规范化：去空白、去尾部斜杠
pub fn normalize(raw: &str) -> String {
    raw.trim().trim_end_matches('/').to_string()
}

/// 拆 (scheme, host, "/path…")；只处理 `scheme://host/path` 这种简单形式
fn split(url: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let end = rest.find('/').unwrap_or(rest.len());
    Some((scheme, &rest[..end], &rest[end..]))
}

fn official_bases() -> Vec<String> {
    let mut out = Vec::with_capacity(2);
    for raw in [PRIMARY, FALLBACK] {
        let b = normalize(raw);
        if !b.is_empty() && !out.contains(&b) {
            out.push(b);
        }
    }
    out
}

fn host_matches_base(host_lower: &str, base: &str) -> bool {
    let b = normalize(base);
    if b.is_empty() {
        return false;
    }
    let bh = match split(&b) {
        Some((_, h, _)) => h.to_ascii_lowercase(),
        None => b.split('/').next().unwrap_or("").to_ascii_lowercase(),
    };
    if bh.is_empty() {
        return false;
    }
    let apex = bh.strip_prefix("www.").unwrap_or(&bh);
    host_lower == bh || host_lower == apex
}

fn host_is_official(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    if h.is_empty() {
        return false;
    }
    host_matches_base(&h, PRIMARY) || host_matches_base(&h, FALLBACK)
}

/// 配置地址 → 候选线路。
///
/// - 空 / 官方域名（由构建期环境变量注入，支持 http/https）→ 返回非空的 `[PRIMARY, FALLBACK]`；
///   若构建时未注入任何官方域名，返回空列表（不主动连接任何远端）；
/// - 自定义地址 → 只有它自己（尊重用户显式配置，不再试图改域名）。
pub fn candidates(configured: &str) -> Vec<String> {
    let base = normalize(configured);
    if base.is_empty() || is_official(&base) {
        official_bases()
    } else {
        vec![base]
    }
}

/// 当前配置（或构建期注入）是否至少有一个可用后端地址。
pub fn is_configured(configured: &str) -> bool {
    !candidates(configured).is_empty()
}

/// 是否官方域名（用于配置迁移与自更新等判断）。
/// 兼容没写 scheme 的旧配置值（如 `primary.example.com`）。
pub fn is_official(base: &str) -> bool {
    let b = normalize(base);
    let host = match split(&b) {
        Some((_, host, _)) => host.to_string(),
        None => b.split('/').next().unwrap_or("").to_string(),
    };
    host_is_official(&host)
}

/// 进程内线路记忆：key（配置地址）→ 上次成功的线路下标
fn sticky() -> &'static Mutex<HashMap<String, usize>> {
    static STICKY: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    STICKY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 测速结果缓存：15 分钟内复用，过期后由 `speedtest::ensure` 重新测。
const SPEED_TTL_OK: Duration = Duration::from_secs(900);
/// 两条线都没测通（离线/被墙）时的短缓存，避免每个请求都重新探测。
const SPEED_TTL_FAIL: Duration = Duration::from_secs(60);

struct SpeedEntry {
    order: Vec<usize>,
    at: Instant,
    ok: bool,
}

fn speed_cache() -> &'static Mutex<HashMap<String, SpeedEntry>> {
    static SPEED: OnceLock<Mutex<HashMap<String, SpeedEntry>>> = OnceLock::new();
    SPEED.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 记录一次测速给出的线路顺序（`ok=false` 表示两条线都没测通，用短 TTL 缓存）
pub fn set_speed_order(key: &str, order: Vec<usize>, ok: bool) {
    if let Ok(mut m) = speed_cache().lock() {
        m.insert(
            key.to_string(),
            SpeedEntry {
                order,
                at: Instant::now(),
                ok,
            },
        );
    }
}

/// 取仍在有效期内的测速顺序；过期、长度不符或从未测过返回 `None`
pub fn speed_order(key: &str, len: usize) -> Option<Vec<usize>> {
    let g = speed_cache().lock().ok()?;
    let e = g.get(key)?;
    let ttl = if e.ok { SPEED_TTL_OK } else { SPEED_TTL_FAIL };
    if e.at.elapsed() > ttl || e.order.len() != len {
        return None;
    }
    Some(e.order.clone())
}

/// 线路请求失败后丢弃测速结果，下一次请求重新测速选路
pub fn invalidate_speed(key: &str) {
    if let Ok(mut m) = speed_cache().lock() {
        m.remove(key);
    }
}

/// 尝试顺序：有测速结果就按「快 → 慢」；否则上次成功的线路最前，其余自然顺序
/// （`.com` → `.cn`）。线路失败时调用方会 `invalidate_speed`，下次重新测速。
pub fn try_order(key: &str, len: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    if let Some(order) = speed_order(key, len) {
        return order;
    }
    let start = sticky()
        .lock()
        .ok()
        .and_then(|m| m.get(key).copied())
        .filter(|i| *i < len)
        .unwrap_or(0);
    (0..len).map(|k| (start + k) % len).collect()
}

/// 记住某条线路可用
pub fn remember(key: &str, idx: usize) {
    if let Ok(mut m) = sticky().lock() {
        m.insert(key.to_string(), idx);
    }
}

/// 取第 `idx` 条线路（越界回落到第一条，避免空列表 panic）
pub fn at(bases: &[String], idx: usize) -> String {
    bases
        .get(idx)
        .or_else(|| bases.first())
        .cloned()
        .unwrap_or_default()
}

/// 当前应使用的线路（记忆优先，否则第一条）
pub fn current(key: &str, bases: &[String]) -> String {
    let idx = try_order(key, bases.len()).first().copied().unwrap_or(0);
    at(bases, idx)
}

/// 把指向官方域名的绝对 URL 改写到 `base` 线路；非官方域名返回 `None`
/// （票据 URL、字体 URL 都是官方域名，下载时可以跟着线路走）。
pub fn rehost(url: &str, base: &str) -> Option<String> {
    let (_, host, rest) = split(url)?;
    if !host_is_official(host) {
        return None;
    }
    Some(format!("{}{}", normalize(base), rest))
}

#[cfg(test)]
pub fn reset_sticky() {
    if let Ok(mut m) = sticky().lock() {
        m.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_config_gets_both_lines_com_first() {
        let expected = official_bases();
        if expected.is_empty() {
            assert!(candidates("").is_empty());
            assert!(!is_configured(""));
            return;
        }
        assert_eq!(candidates(""), expected);
        assert!(is_configured(""));
        if !PRIMARY.is_empty() {
            assert_eq!(candidates(PRIMARY), expected);
            assert_eq!(candidates(&format!("{PRIMARY}/")), expected);
        }
        if !FALLBACK.is_empty() {
            assert_eq!(candidates(FALLBACK), expected);
        }
    }

    #[test]
    fn empty_or_custom_config() {
        assert_eq!(candidates("   "), official_bases());
        assert_eq!(
            candidates("http://localhost:5220/"),
            vec!["http://localhost:5220".to_string()]
        );
        assert_eq!(candidates("https://example.com").len(), 1);
    }

    #[test]
    fn sticky_moves_working_line_first() {
        reset_sticky();
        let key = "https://primary.example.invalid#sticky-test";
        assert_eq!(try_order(key, 2), vec![0, 1]);
        remember(key, 1);
        assert_eq!(try_order(key, 2), vec![1, 0]);
        // 越界的记忆不该 panic，也不该改变顺序
        remember(key, 9);
        assert_eq!(try_order(key, 2), vec![0, 1]);
        reset_sticky();
    }

    #[test]
    fn rehost_only_official_domains() {
        if !PRIMARY.is_empty() && !FALLBACK.is_empty() {
            assert_eq!(
                rehost(&format!("{FALLBACK}/fonts/a.ttf"), PRIMARY),
                Some(format!("{PRIMARY}/fonts/a.ttf"))
            );
            assert_eq!(
                rehost(&format!("{PRIMARY}/api/x?t=1"), FALLBACK),
                Some(format!("{FALLBACK}/api/x?t=1"))
            );
        }
        assert_eq!(rehost("https://cdn.example.com/a.zip", "https://custom.invalid"), None);
        assert_eq!(rehost("/relative/path", "https://custom.invalid"), None);
    }
}
