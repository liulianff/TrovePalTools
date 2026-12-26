//! 对接 trovepal 后端协议(契约与 C++ / Go v1.0.2 逐字节一致):
//!
//! ```text
//! POST /api/auth/init-session          匿名直调(边缘层要求 Origin)
//! GET  /api/Language/installer/info/{lang}   会话签名
//! POST /api/download/ticket            会话签名 → 相对 url?ticket=
//! GET  {ticket url}                    免签名头(边缘层仍要 Origin)
//! GET  /api/public/app-releases        免会话,仅需 Origin
//! ```
//!
//! 签名:四头 `X-Session-Id` / `X-Timestamp`(秒,±120s)/ `X-Nonce` / `X-Signature`,
//! `rawString = "{METHOD}\n{Path}\n{sortedQuery}\n{ts}\n{nonce}"`,
//! HMAC-SHA256 的 key 为 base64 解码后的 32 字节,输出标准 base64。
//! 边缘层对 `/api` 强制 Origin 校验,所有请求必须带站点自身 Origin。

use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::diag;
use crate::endpoints;
use crate::util::nonce32;

type HmacSha256 = Hmac<Sha256>;

/// 握手单次超时。线路挂了要尽快切到备用线路，不能等客户端 330s 的总超时。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
/// 签名 / 公共 API 单次超时。下载不走这里（流式，沿用 client 的 330s）。
const API_TIMEOUT: Duration = Duration::from_secs(30);
const RECOVERY_COOLDOWN: Duration = Duration::from_secs(45);
const MAX_403_BODY: u64 = 4096;

/// 下载进度快照：`done` 已下载字节，`total` 为 `None` 表示服务器没给 Content-Length。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DownloadProgress {
    pub done: u64,
    pub total: Option<u64>,
}

impl DownloadProgress {
    /// 0–100；总长度未知时返回 0（调用方应改用不定态进度条）。
    pub fn pct(&self) -> f64 {
        match self.total {
            Some(t) if t > 0 => (self.done.min(t) as f64) * 100.0 / t as f64,
            _ => 0.0,
        }
    }

    /// `"12.3 MB / 45.6 MB"`，总长未知时只显示已下载的 `"12.3 MB"`。
    pub fn label(&self) -> String {
        match self.total {
            Some(t) if t > 0 => format!("{} / {}", format_mb(self.done), format_mb(t)),
            _ => format_mb(self.done),
        }
    }
}

/// 字节数 → MB 文案（≥100 MB 取整、≥10 MB 一位小数、其余两位）。
pub fn format_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 100.0 {
        format!("{mb:.0} MB")
    } else if mb >= 10.0 {
        format!("{mb:.1} MB")
    } else {
        format!("{mb:.2} MB")
    }
}

fn wall_now_ms() -> Option<i64> {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok(),
        Err(e) => i64::try_from(e.duration().as_millis()).ok()?.checked_neg(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClockSource {
    ServerTime,
    DateHeader,
    LocalFallback,
}

#[derive(Clone)]
struct Clock {
    anchor_server_ms: i64,
    anchor_mono: Instant,
    offset_ms: i64,
    source: ClockSource,
    wall_at_sample_ms: i64,
}

impl Clock {
    fn server_now_ms(&self) -> Option<i64> {
        let elapsed = i64::try_from(self.anchor_mono.elapsed().as_millis()).ok()?;
        self.anchor_server_ms.checked_add(elapsed)
    }
}

/// 纯校准：墙钟只用于偏差诊断，签名时间锚定在单调钟中点。
/// 握手期间墙钟跳变时不使用该样本。
fn calibrate(
    sent_wall_ms: i64,
    sent_mono: Instant,
    recv_mono: Instant,
    recv_wall_ms: i64,
    server_ms: i64,
    source: ClockSource,
) -> Option<Clock> {
    let rtt = i64::try_from(recv_mono.checked_duration_since(sent_mono)?.as_millis()).ok()?;
    if rtt > 10_000 {
        return None;
    }
    let wall_delta = i128::from(recv_wall_ms) - i128::from(sent_wall_ms);
    if (wall_delta - i128::from(rtt)).abs() > 2_000 {
        return None;
    }
    let half = rtt / 2;
    let wall_mid = sent_wall_ms.checked_add(half)?;
    Some(Clock {
        anchor_server_ms: server_ms,
        anchor_mono: sent_mono.checked_add(Duration::from_millis(u64::try_from(half).ok()?))?,
        offset_ms: server_ms.checked_sub(wall_mid)?,
        source,
        wall_at_sample_ms: wall_mid,
    })
}

fn parse_server_time(value: &serde_json::Value) -> Option<i64> {
    let sec = value.as_i64()?;
    (1_577_836_800..=4_102_444_800)
        .contains(&sec)
        .then(|| sec.checked_mul(1000))?
}

fn parse_expires_at(value: &serde_json::Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value.as_str()?)
        .ok()
        .map(|d| d.timestamp_millis())
}

/// 期限计算与网络解析分开，便于覆盖缺失和越界字段。
fn session_deadlines(
    now_ms: i64,
    refresh_in: Option<i64>,
    expires_at_ms: Option<i64>,
) -> (i64, Option<i64>) {
    let refresh_deadline = refresh_in
        .filter(|s| (1..=3600).contains(s))
        .and_then(|s| s.checked_mul(1000))
        .and_then(|ms| now_ms.checked_add(ms));
    let expiry = expires_at_ms.filter(|ms| ms.checked_sub(30_000).is_some());
    let refresh_deadline = refresh_deadline.unwrap_or_else(|| {
        if expiry.is_some() {
            i64::MAX
        } else {
            now_ms.saturating_add(300_000)
        }
    });
    (refresh_deadline, expiry)
}

fn effective_deadline_ms(refresh_deadline_ms: i64, expires_at_ms: Option<i64>) -> i64 {
    expires_at_ms
        .and_then(|e| e.checked_sub(30_000))
        .map_or(refresh_deadline_ms, |e| e.min(refresh_deadline_ms))
}

fn known_403_message(body: &[u8]) -> Option<&'static str> {
    let value: serde_json::Value = serde_json::from_slice(body).ok()?;
    match value.get("message")?.as_str()? {
        "Timestamp expired" => Some("Timestamp expired"),
        "Session expired or invalid" => Some("Session expired or invalid"),
        "Nonce reused" => Some("Nonce reused"),
        "Invalid signature" => Some("Invalid signature"),
        "Origin not allowed" => Some("Origin not allowed"),
        _ => None,
    }
}

/// 后端 DTO 的 `string?` 字段序列化成 null 时的宽容反序列化：统一落成空串。
///
/// 背景：后端 `InstallerInfoDto` 的 version/message/sha256/downloadUrl、
/// app-releases 的 Notes 等都是 `string?`。Go（mygo）版对 null 落 string
/// 字段宽容（留空），serde 直接报 `invalid type: null, expected a string`
/// ——「检查汉化」因此弹「无法连接更新服务器」。
fn null_to_empty_string<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct InstallerInfo {
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub version: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub message: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub sha256: String,
    pub size_bytes: i64,
    pub available: bool,
    pub building: bool,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub download_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppRelease {
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub version: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub title: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub notes: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub released_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppLatestBinary {
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub version: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub file_name: String,
    pub size_bytes: i64,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub sha256: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub download_url: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub release_title: String,
    #[serde(default, deserialize_with = "null_to_empty_string")]
    pub release_notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppLatest {
    pub version: String,
    pub file_name: String,
    pub size_bytes: i64,
    pub sha256: String,
    pub download_url: String,
    pub release_logged: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<AppLatestBinary>,
}

#[derive(Clone)]
struct Session {
    id: String,
    secret: Vec<u8>,
    /// 会话建立时使用的线路：Origin 头与请求 URL 必须同一条线路
    base: String,
    clock: Clock,
    refresh_deadline_ms: i64,
    expires_at_ms: Option<i64>,
}

impl Session {
    fn is_fresh(&self) -> bool {
        let (Some(now), Some(wall)) = (self.clock.server_now_ms(), wall_now_ms()) else {
            return false;
        };
        let deadline = effective_deadline_ms(self.refresh_deadline_ms, self.expires_at_ms);
        let drift = (i128::from(wall) + i128::from(self.clock.offset_ms) - i128::from(now)).abs();
        now < deadline && drift <= 30_000
    }
}

/// 单次尝试失败的性质：换线路能解决，还是直接上报。
enum LineErr {
    /// 传输层失败（DNS/连接/超时/TLS/读响应体）或网关 502/503/504：换下一条线路
    Switch(String),
    /// 业务/后端错误：换线路也不会变好，直接上报
    Fatal(String),
}

/// 线路级故障：边缘/反代不可用的网关状态。
///
/// `502/503/504` 与 `52x` 均为常见的网关/链路不可用状态，
/// 切换到备用线路值得重试一次。
/// `500` 等应用层错误不在此列——换线路不会变好。
fn is_gateway_status(status: u16) -> bool {
    (502..=504).contains(&status) || (520..=526).contains(&status)
}

pub struct Client {
    http: reqwest::blocking::Client,
    handshake_http: reqwest::blocking::Client,
    /// 配置里的后端地址（规范化后），作为线路记忆的 key
    key: String,
    /// 候选线路：官方域名 → [.com, .cn]；自定义地址 → 只有它自己
    bases: Vec<String>,
    init: Mutex<()>,
    session: Mutex<Option<Session>>,
    recovery_cooldown: Mutex<Option<Instant>>,
}

impl Client {
    pub fn new(base: &str) -> Self {
        let key = endpoints::normalize(base);
        let bases = endpoints::candidates(&key);
        Self {
            http: Self::build_http(),
            handshake_http: Self::build_handshake_http(),
            key,
            bases,
            init: Mutex::new(()),
            session: Mutex::new(None),
            recovery_cooldown: Mutex::new(None),
        }
    }

    // 账号和反馈请求不跟随重定向，避免携带凭据和附件跨来源重发。
    pub(crate) fn for_desktop(base: &str) -> Result<Self, String> {
        let key = crate::desktop_auth::desktop_origin(base);
        let http = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| format!("创建桌面客户端失败: {e}"))?;
        Ok(Self {
            bases: endpoints::candidates(&key),
            key,
            http,
            handshake_http: Self::build_handshake_http(),
            init: Mutex::new(()),
            session: Mutex::new(None),
            recovery_cooldown: Mutex::new(None),
        })
    }

    fn build_http() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(330))
            .connect_timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    }

    fn build_handshake_http() -> reqwest::blocking::Client {
        reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(HANDSHAKE_TIMEOUT)
            .connect_timeout(HANDSHAKE_TIMEOUT)
            .build()
            .expect("握手 HTTP 客户端应可创建")
    }

    /// 测试用：直接指定候选线路（跳过 endpoints::candidates 的域名推断）
    #[cfg(test)]
    fn with_bases(key: &str, bases: Vec<String>) -> Self {
        assert!(!bases.is_empty());
        Self {
            http: Self::build_http(),
            handshake_http: Self::build_handshake_http(),
            key: key.to_string(),
            bases,
            init: Mutex::new(()),
            session: Mutex::new(None),
            recovery_cooldown: Mutex::new(None),
        }
    }

    /// 当前使用的后台线路（粘性：进程内记住上次成功的那条）
    pub fn base(&self) -> String {
        endpoints::current(&self.key, &self.bases)
    }

    fn lock_session(&self) -> MutexGuard<'_, Option<Session>> {
        self.session.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_cooldown(&self) -> MutexGuard<'_, Option<Instant>> {
        self.recovery_cooldown
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// 会话失效(403 或 backend 变更时)
    pub fn reset(&self) {
        *self.lock_session() = None;
    }

    /// 只清理与失败请求同一个 session，防止迟到 403 擦掉别的线程刚建好的新会话
    fn reset_if_id(&self, id: &str) {
        let mut g = self.lock_session();
        if g.as_ref().map(|s| s.id.as_str()) == Some(id) {
            *g = None;
        }
    }

    /// 在指定线路上握手。超时单独收紧；失败分类交给调用方决定是否换线路。
    fn handshake(&self, base: &str) -> Result<Session, LineErr> {
        let url = format!("{base}/api/auth/init-session");
        for attempt in 0..2 {
            let sent_wall_ms = wall_now_ms()
                .ok_or_else(|| LineErr::Fatal("本机墙钟超出可表示范围".to_string()))?;
            let sent_mono = Instant::now();
            let resp = self
                .handshake_http
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Origin", base)
                .header("Cache-Control", "no-store")
                .body(r#"{"anonymous":true}"#)
                .send()
                .map_err(|e| LineErr::Switch(diag::net_failure("net", "建立会话", &url, &e)))?;
            let recv_mono = Instant::now();
            let recv_wall_ms = wall_now_ms()
                .ok_or_else(|| LineErr::Fatal("本机墙钟超出可表示范围".to_string()))?;
            let status = resp.status().as_u16();
            // Date 和缓存状态必须在读 body 前取出；重定向已在专用客户端禁用。
            let date_ms = resp
                .headers()
                .get(reqwest::header::DATE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| chrono::DateTime::parse_from_rfc2822(v).ok())
                .map(|d| d.timestamp_millis());
            let age_positive = resp
                .headers()
                .get(reqwest::header::AGE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .is_some_and(|age| age > 0);
            let cache_hit = [
                "x-cache",
                "x-cache-status",
                "cf-cache-status",
                "cdn-cache-status",
                "cache-status",
            ]
            .iter()
            .filter_map(|name| resp.headers().get(*name))
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.to_ascii_lowercase().contains("hit"));
            if status != 200 {
                diag::warn("net", format!("握手失败 status={status}"));
                let msg = format!("init-session HTTP {status}");
                return Err(if is_gateway_status(status) {
                    LineErr::Switch(msg)
                } else {
                    LineErr::Fatal(msg)
                });
            }
            let rtt_ms = i64::try_from(recv_mono.duration_since(sent_mono).as_millis())
                .map_err(|_| LineErr::Fatal("握手 RTT 超出可表示范围".to_string()))?;
            if rtt_ms > 10_000 || age_positive || cache_hit {
                diag::warn("net", format!("握手样本作废 status={status} rtt_ms={rtt_ms} age_positive={age_positive} cache_hit={cache_hit} attempt={attempt}"));
                if attempt == 0 {
                    continue;
                }
                // 这条线路持续给不出可信样本（慢/被缓存）：当成线路级故障，让上层换线路。
                return Err(LineErr::Switch(
                    "握手校准失败：响应过慢或疑似缓存".to_string(),
                ));
            }
            let body = resp
                .text()
                .map_err(|e| LineErr::Switch(diag::net_failure("net", "读取会话响应", &url, &e)))?;
            let value: serde_json::Value = serde_json::from_str(&body)
                .map_err(|_| LineErr::Fatal("init-session JSON 无效".to_string()))?;
            let id = value
                .get("sessionId")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| LineErr::Fatal("init-session sessionId 缺失或为空".to_string()))?;
            let secret = value
                .get("secret")
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| LineErr::Fatal("init-session secret 缺失或为空".to_string()))?;
            let key = base64::engine::general_purpose::STANDARD
                .decode(secret.as_bytes())
                .map_err(|_| LineErr::Fatal("init-session secret 非 base64".to_string()))?;
            if key.is_empty() {
                return Err(LineErr::Fatal("init-session secret 为空".to_string()));
            }
            let server_ms = value.get("serverTime").and_then(parse_server_time);
            if let (Some(server_ms), Some(date_ms)) = (server_ms, date_ms) {
                if (i128::from(server_ms) - i128::from(date_ms)).abs() > 10_000 {
                    diag::warn(
                        "net",
                        format!(
                            "握手时间源差异 status={status} delta_ms={}",
                            i128::from(server_ms) - i128::from(date_ms)
                        ),
                    );
                }
            }
            let wall_jumped =
                (i128::from(recv_wall_ms) - i128::from(sent_wall_ms) - i128::from(rtt_ms)).abs()
                    > 2_000;
            let clock = if wall_jumped {
                diag::warn(
                    "net",
                    format!("握手期间墙钟跳变 status={status} rtt_ms={rtt_ms}"),
                );
                // 跳变时舍弃中点样本；Date 可在接收瞬间重新锚定。
                date_ms.and_then(|ms| {
                    calibrate(
                        recv_wall_ms,
                        recv_mono,
                        recv_mono,
                        recv_wall_ms,
                        ms,
                        ClockSource::DateHeader,
                    )
                })
            } else {
                server_ms
                    .and_then(|ms| {
                        calibrate(
                            sent_wall_ms,
                            sent_mono,
                            recv_mono,
                            recv_wall_ms,
                            ms,
                            ClockSource::ServerTime,
                        )
                    })
                    .or_else(|| {
                        date_ms.and_then(|ms| {
                            calibrate(
                                sent_wall_ms,
                                sent_mono,
                                recv_mono,
                                recv_wall_ms,
                                ms,
                                ClockSource::DateHeader,
                            )
                        })
                    })
            };
            let clock = clock.unwrap_or_else(|| {
                diag::warn(
                    "net",
                    format!(
                        "握手没有可信时间源 status={status} source=LocalFallback rtt_ms={rtt_ms}"
                    ),
                );
                Clock {
                    anchor_server_ms: recv_wall_ms,
                    anchor_mono: recv_mono,
                    offset_ms: 0,
                    source: ClockSource::LocalFallback,
                    wall_at_sample_ms: recv_wall_ms,
                }
            });
            let now_ms = clock
                .server_now_ms()
                .ok_or_else(|| LineErr::Fatal("校准时间超出可表示范围".to_string()))?;
            let refresh_in = value.get("refreshIn").and_then(|v| v.as_i64());
            let expires_at_ms = value.get("expiresAt").and_then(parse_expires_at);
            let (refresh_deadline_ms, expires_at_ms) =
                session_deadlines(now_ms, refresh_in, expires_at_ms);
            diag::debug("net", format!("握手校准 status={status} source={:?} rtt_ms={rtt_ms} offset_ms={} wall_sample_ms={} deadline_ms={}", clock.source, clock.offset_ms, clock.wall_at_sample_ms, effective_deadline_ms(refresh_deadline_ms, expires_at_ms)));
            return Ok(Session {
                id: id.to_string(),
                secret: key,
                base: base.to_string(),
                clock,
                refresh_deadline_ms,
                expires_at_ms,
            });
        }
        unreachable!("握手采样最多两次")
    }

    /// 取（或建立）第 `idx` 条线路上的会话快照；握手成功即记住该线路
    fn session_on(&self, idx: usize) -> Result<Session, LineErr> {
        let base = endpoints::at(&self.bases, idx);
        if let Some(s) = self
            .lock_session()
            .as_ref()
            .filter(|s| s.base == base && s.is_fresh())
            .cloned()
        {
            return Ok(s);
        }
        let _init = self.init.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = self
            .lock_session()
            .as_ref()
            .filter(|s| s.base == base && s.is_fresh())
            .cloned()
        {
            return Ok(s);
        }
        let sess = self.handshake(&base)?;
        *self.lock_session() = Some(sess.clone());
        endpoints::remember(&self.key, idx);
        Ok(sess)
    }

    fn sign(
        &self,
        sess: &Session,
        method: &str,
        path: &str,
    ) -> Result<Vec<(&'static str, String)>, String> {
        let ts = sess
            .clock
            .server_now_ms()
            .ok_or_else(|| "校准时间超出可表示范围".to_string())?
            .div_euclid(1000)
            .to_string();
        let nc = nonce32();
        let raw = format!("{method}\n{path}\n\n{ts}\n{nc}");
        let mut mac = HmacSha256::new_from_slice(&sess.secret).map_err(|e| e.to_string())?;
        mac.update(raw.as_bytes());
        let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        Ok(vec![
            ("Origin", sess.base.clone()),
            ("X-Session-Id", sess.id.clone()),
            ("X-Timestamp", ts),
            ("X-Nonce", nc),
            ("X-Signature", sig),
        ])
    }

    /// 发起带会话签名的请求，返回 `(status, body, 实际使用的线路)`。
    ///
    /// - 传输层失败 / 网关 502-504、52x：换下一条线路（主线路 → 备用线路），最多各试一次；
    /// - 指定的两类 403：只清「本请求用的那个 session」后重新握手，在同线路上重试一次；
    /// - 其他状态码原样返回。
    fn signed_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<u8>, String), String> {
        // 首次/过期时测速选路（官方双线路；自定义单线路直接跳过）
        crate::speedtest::ensure(&self.key);
        let mut excluded: Vec<usize> = Vec::new();
        let mut last_err = String::from("签名请求失败");
        let mut recovered = false;

        loop {
            let Some(idx) = endpoints::try_order(&self.key, self.bases.len())
                .into_iter()
                .find(|i| !excluded.contains(i))
            else {
                if self.bases.is_empty() {
                    return Err(endpoints::not_configured_err());
                }
                diag::error("net", format!("{method} {path} 全部线路均失败: {last_err}"));
                return Err(last_err);
            };
            let base = endpoints::at(&self.bases, idx);

            let sess = match self.session_on(idx) {
                Ok(s) => s,
                Err(LineErr::Fatal(e)) => {
                    if recovered {
                        diag::warn("net", "403 恢复握手失败 status=403 kind=fatal");
                    }
                    return Err(e);
                }
                Err(LineErr::Switch(e)) => {
                    if recovered {
                        diag::warn("net", "403 恢复握手失败 status=403 kind=switch");
                    }
                    diag::warn(
                        "net",
                        format!("{method} {path} 在 {base} 握手失败，尝试备用线路"),
                    );
                    last_err = e;
                    excluded.push(idx);
                    // 这条线路失败了：丢弃测速结果，下次请求重新测速选路
                    crate::endpoints::invalidate_speed(&self.key);
                    continue;
                }
            };

            // 取快照到签名之间若有别的线程换了会话，重新走快路径取当前快照。
            // 注意：`Option::is_none_or` 需要 Rust 1.82，而 workspace MSRV 是 1.80。
            let replaced = self.lock_session().as_ref().map_or(true, |current| {
                current.id != sess.id || current.base != sess.base
            });
            if replaced {
                continue;
            }

            let url = format!("{base}{path}");
            let mut req = self
                .http
                .request(
                    method.parse().map_err(|_| format!("非法方法 {method}"))?,
                    url.clone(),
                )
                .timeout(API_TIMEOUT);
            for (k, v) in self.sign(&sess, method, path)? {
                req = req.header(k, v);
            }
            if let Some(b) = body {
                req = req
                    .header("Content-Type", "application/json")
                    .body(b.to_vec());
            }
            let resp = match req.send() {
                Ok(r) => r,
                Err(e) => {
                    diag::warn(
                        "net",
                        format!("{method} {path} 在 {base} 请求失败，尝试备用线路"),
                    );
                    last_err = diag::net_failure("net", &format!("请求 {path}"), &url, &e);
                    excluded.push(idx);
                    // 这条线路失败了：丢弃测速结果，下次请求重新测速选路
                    crate::endpoints::invalidate_speed(&self.key);
                    continue;
                }
            };
            let status = resp.status().as_u16();
            if is_gateway_status(status) {
                let body = resp.text().unwrap_or_default();
                diag::http_failure("net", &format!("请求 {path}"), &url, status, &body);
                diag::warn(
                    "net",
                    format!("{method} {path} 在 {base} 返回 {status}，尝试备用线路"),
                );
                last_err = format!("{method} {path} 返回 HTTP {status}");
                excluded.push(idx);
                crate::endpoints::invalidate_speed(&self.key);
                continue;
            }
            if status == 403 {
                let mut bytes = Vec::new();
                let declared_len = resp.content_length();
                // 403 正文最多返回 4 KiB；超过上限或长度未知且达到上限时写入截断标记。
                // 先按未改写的前 4 KiB 解析 message，再决定是否恢复。
                if let Err(e) = resp.take(MAX_403_BODY).read_to_end(&mut bytes) {
                    diag::warn("net", format!("读取 403 响应体失败 status=403 err={e}"));
                    last_err = format!("读取 403 响应体失败: {e}");
                    excluded.push(idx);
                    // 这条线路失败了：丢弃测速结果，下次请求重新测速选路
                    crate::endpoints::invalidate_speed(&self.key);
                    continue;
                }
                let message = known_403_message(&bytes);
                let recoverable = matches!(
                    message,
                    Some("Timestamp expired" | "Session expired or invalid")
                );
                if bytes.len() == MAX_403_BODY as usize && declared_len != Some(MAX_403_BODY) {
                    let marker = b"...[truncated]";
                    bytes.truncate(MAX_403_BODY as usize - marker.len());
                    bytes.extend_from_slice(marker);
                }
                diag::warn(
                    "net",
                    format!(
                        "签名请求 status=403 message={} recovered={recovered}",
                        message.unwrap_or("other")
                    ),
                );
                endpoints::remember(&self.key, idx);
                if recoverable && !recovered {
                    if self
                        .lock_cooldown()
                        .as_ref()
                        .is_some_and(|until| Instant::now() < *until)
                    {
                        diag::warn("net", "403 恢复冷却中 status=403");
                        return Err(format!(
                            "签名请求 HTTP 403 ({})，恢复冷却中",
                            message.unwrap_or("other")
                        ));
                    }
                    recovered = true;
                    self.reset_if_id(&sess.id);
                    last_err = format!("签名请求 HTTP 403 ({})", message.unwrap_or("other"));
                    continue;
                }
                if recoverable && recovered {
                    *self.lock_cooldown() = Instant::now().checked_add(RECOVERY_COOLDOWN);
                    diag::warn(
                        "net",
                        format!(
                            "403 恢复后仍失败 status=403 message={} cooldown_s=45",
                            message.unwrap_or("other")
                        ),
                    );
                }
                return Ok((status, bytes, base));
            }
            let bytes = match resp.bytes() {
                Ok(b) => b.to_vec(),
                Err(e) => {
                    last_err = diag::net_failure("net", "读取响应体", &url, &e);
                    excluded.push(idx);
                    // 这条线路失败了：丢弃测速结果，下次请求重新测速选路
                    crate::endpoints::invalidate_speed(&self.key);
                    continue;
                }
            };
            endpoints::remember(&self.key, idx);
            return Ok((status, bytes, base));
        }
    }

    /// 免会话 GET（`/api/public/*`，只需 Origin）；线路失败同样切换
    fn public_get(&self, path_and_query: &str, action: &str) -> Result<Vec<u8>, String> {
        crate::speedtest::ensure(&self.key);
        let mut excluded: Vec<usize> = Vec::new();
        let mut last_err = format!("{action}失败");

        loop {
            let Some(idx) = endpoints::try_order(&self.key, self.bases.len())
                .into_iter()
                .find(|i| !excluded.contains(i))
            else {
                if self.bases.is_empty() {
                    return Err(endpoints::not_configured_err());
                }
                return Err(last_err);
            };
            let base = endpoints::at(&self.bases, idx);
            let url = format!("{base}{path_and_query}");
            let resp = match self
                .http
                .get(&url)
                .header("Origin", &base)
                .timeout(Duration::from_secs(15))
                .send()
            {
                Ok(r) => r,
                Err(e) => {
                    diag::warn("net", format!("{action} 在 {base} 请求失败，尝试备用线路"));
                    last_err = diag::net_failure("net", action, &url, &e);
                    excluded.push(idx);
                    // 这条线路失败了：丢弃测速结果，下次请求重新测速选路
                    crate::endpoints::invalidate_speed(&self.key);
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let body = match resp.text() {
                Ok(t) => t,
                Err(e) => {
                    diag::warn(
                        "net",
                        format!("{action} 在 {base} 读取响应失败，尝试备用线路"),
                    );
                    last_err = diag::net_failure("net", action, &url, &e);
                    excluded.push(idx);
                    // 这条线路失败了：丢弃测速结果，下次请求重新测速选路
                    crate::endpoints::invalidate_speed(&self.key);
                    continue;
                }
            };
            if is_gateway_status(status) {
                diag::http_failure("net", action, &url, status, &body);
                diag::warn(
                    "net",
                    format!("{action} 在 {base} 返回 {status}，尝试备用线路"),
                );
                last_err = format!("{action} HTTP {status}");
                excluded.push(idx);
                crate::endpoints::invalidate_speed(&self.key);
                continue;
            }
            if status != 200 {
                diag::http_failure("net", action, &url, status, &body);
                return Err(format!("{action} HTTP {status}"));
            }
            endpoints::remember(&self.key, idx);
            return Ok(body.into_bytes());
        }
    }

    /// 匿名签名 JSON POST（用于桌面授权 exchange / refresh / logout）。
    pub(crate) fn signed_post_json(
        &self,
        path: &str,
        payload: &serde_json::Value,
    ) -> Result<(u16, Vec<u8>), String> {
        let body = serde_json::to_vec(payload).map_err(|e| format!("序列化请求失败: {e}"))?;
        let (status, bytes, _) = self.signed_request("POST", path, Some(&body))?;
        Ok((status, bytes))
    }

    /// 获取一次性写操作挑战头（X-Session-Id / X-Challenge-Id / X-Challenge-Sig）。
    fn fetch_challenge_headers(
        &self,
        idx: usize,
        base: &str,
        bearer: &str,
        intent: &str,
    ) -> Result<Vec<(&'static str, String)>, String> {
        let sess = match self.session_on(idx) {
            Ok(s) => s,
            Err(LineErr::Fatal(e) | LineErr::Switch(e)) => return Err(e),
        };
        let url = format!("{base}/api/auth/challenge");
        let payload = serde_json::json!({ "intent": intent });
        let resp = self
            .http
            .post(&url)
            .timeout(API_TIMEOUT)
            .header("Origin", base)
            .header("Authorization", format!("Bearer {bearer}"))
            .header("X-Session-Id", &sess.id)
            .header("Content-Type", "application/json")
            .json(&payload)
            .send()
            .map_err(|e| format!("申请操作挑战失败: {e}"))?;

        let status = resp.status().as_u16();
        let bytes = resp.bytes().map_err(|e| format!("读取挑战响应失败: {e}"))?;
        if status == 401 {
            return Err("UNAUTHORIZED".to_string());
        }
        if status != 200 {
            let msg = crate::desktop_auth::parse_error_message(&bytes, status);
            return Err(format!("申请操作挑战失败: {msg}"));
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct ChallengeResp {
            challenge_id: String,
            challenge_string: String,
        }

        let ch: ChallengeResp =
            serde_json::from_slice(&bytes).map_err(|e| format!("解析挑战响应失败: {e}"))?;
        let mut mac =
            HmacSha256::new_from_slice(&sess.secret).map_err(|_| "HMAC 初始化失败".to_string())?;
        mac.update(ch.challenge_string.as_bytes());
        let sig = base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());

        Ok(vec![
            ("X-Session-Id", sess.id),
            ("X-Challenge-Id", ch.challenge_id),
            ("X-Challenge-Sig", sig),
        ])
    }

    /// 带 Bearer 令牌的 JSON 请求（可选一次性挑战，用于反馈读写与桌面 me）。
    pub(crate) fn bearer_json_request(
        &self,
        method: &str,
        path: &str,
        bearer: &str,
        payload: Option<&serde_json::Value>,
        require_challenge: bool,
    ) -> Result<(u16, Vec<u8>), String> {
        let mut excluded = Vec::new();
        let mut last_err = String::from("请求失败");

        loop {
            let Some(idx) = endpoints::try_order(&self.key, self.bases.len())
                .into_iter()
                .find(|i| !excluded.contains(i))
            else {
                if self.bases.is_empty() {
                    return Err(endpoints::not_configured_err());
                }
                return Err(last_err);
            };
            let base = endpoints::at(&self.bases, idx);
            let url = format!("{base}{path}");
            let path_no_query = path.split('?').next().unwrap_or(path);

            let challenge_headers = if require_challenge {
                let intent = format!("{method} {path_no_query}");
                match self.fetch_challenge_headers(idx, &base, bearer, &intent) {
                    Ok(h) => h,
                    Err(e) if e == "UNAUTHORIZED" => return Ok((401, Vec::new())),
                    Err(e) => {
                        last_err = e;
                        excluded.push(idx);
                        continue;
                    }
                }
            } else {
                Vec::new()
            };

            let req_method = reqwest::Method::from_bytes(method.as_bytes())
                .map_err(|e| format!("无效 HTTP 方法: {e}"))?;
            let mut req = self
                .http
                .request(req_method, &url)
                .timeout(API_TIMEOUT)
                .header("Origin", &base)
                .header("Authorization", format!("Bearer {bearer}"))
                .header("Accept", "application/json");
            for (k, v) in challenge_headers {
                req = req.header(k, v);
            }
            if let Some(body) = payload {
                req = req.json(body);
            }

            let resp = match req.send() {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("网络请求失败: {e}");
                    excluded.push(idx);
                    continue;
                }
            };
            let status = resp.status().as_u16();
            if matches!(status, 502 | 503 | 504) {
                last_err = format!("网关错误 HTTP {status}");
                excluded.push(idx);
                continue;
            }
            let bytes = resp.bytes().map_err(|e| format!("读取响应失败: {e}"))?.to_vec();
            endpoints::remember(&self.key, idx);
            return Ok((status, bytes));
        }
    }

    /// 带 Bearer 令牌 + 一次性挑战的 multipart/form-data POST（用于原生提交反馈与附件）。
    pub(crate) fn bearer_multipart_post(
        &self,
        path: &str,
        bearer: &str,
        fields: &[(String, String)],
        files: &[(String, String, String, Vec<u8>)],
    ) -> Result<(u16, Vec<u8>), String> {
        let mut excluded = Vec::new();
        let mut last_err = String::from("提交反馈失败");

        loop {
            let Some(idx) = endpoints::try_order(&self.key, self.bases.len())
                .into_iter()
                .find(|i| !excluded.contains(i))
            else {
                if self.bases.is_empty() {
                    return Err(endpoints::not_configured_err());
                }
                return Err(last_err);
            };
            let base = endpoints::at(&self.bases, idx);
            let url = format!("{base}{path}");
            let path_no_query = path.split('?').next().unwrap_or(path);
            let intent = format!("POST {path_no_query}");

            let challenge_headers = match self.fetch_challenge_headers(idx, &base, bearer, &intent) {
                Ok(h) => h,
                Err(e) if e == "UNAUTHORIZED" => return Ok((401, Vec::new())),
                Err(e) => {
                    last_err = e;
                    excluded.push(idx);
                    continue;
                }
            };

            let mut form = reqwest::blocking::multipart::Form::new();
            for (k, v) in fields {
                form = form.text(k.clone(), v.clone());
            }
            for (field_name, file_name, mime, data) in files {
                let part = reqwest::blocking::multipart::Part::bytes(data.clone())
                    .file_name(file_name.clone())
                    .mime_str(mime)
                    .map_err(|e| format!("构造附件 MIME 失败: {e}"))?;
                form = form.part(field_name.clone(), part);
            }

            let mut req = self
                .http
                .post(&url)
                .timeout(Duration::from_secs(60))
                .header("Origin", &base)
                .header("Authorization", format!("Bearer {bearer}"))
                .header("Accept", "application/json")
                .multipart(form);
            for (k, v) in challenge_headers {
                req = req.header(k, v);
            }

            let resp = match req.send() {
                Ok(r) => r,
                Err(e) => {
                    last_err = format!("网络请求失败: {e}");
                    excluded.push(idx);
                    continue;
                }
            };
            let status = resp.status().as_u16();
            if matches!(status, 502 | 503 | 504) {
                last_err = format!("网关错误 HTTP {status}");
                excluded.push(idx);
                continue;
            }
            let bytes = resp.bytes().map_err(|e| format!("读取响应失败: {e}"))?.to_vec();
            endpoints::remember(&self.key, idx);
            return Ok((status, bytes));
        }
    }

    /// 语言包安装信息
    pub fn get_info(&self, language: &str) -> Result<InstallerInfo, String> {
        let path = format!("/api/Language/installer/info/{language}");
        let (status, body, base) = self.signed_request("GET", &path, None)?;
        let url = format!("{base}{path}");
        if status != 200 {
            if status != 403 {
                diag::http_failure(
                    "net",
                    "查询汉化版本",
                    &url,
                    status,
                    &String::from_utf8_lossy(&body),
                );
            }
            return Err(format!("info HTTP {status}"));
        }
        serde_json::from_slice(&body).map_err(|e| {
            diag::parse_failure(
                "net",
                "查询汉化版本",
                &url,
                &e,
                &String::from_utf8_lossy(&body),
            );
            e.to_string()
        })
    }

    /// 软件更新日志(分页)。`api/public` 前缀免会话,仅需 Origin;线路失败同样切换。
    pub fn get_app_releases(&self, limit: i64, offset: i64) -> Result<Vec<AppRelease>, String> {
        let path = format!("/api/public/app-releases?limit={limit}&offset={offset}");
        let body = self.public_get(&path, "拉取更新日志")?;
        let url = format!("{}{path}", self.base());
        serde_json::from_slice(&body).map_err(|e| {
            diag::parse_failure(
                "net",
                "拉取更新日志",
                &url,
                &e,
                &String::from_utf8_lossy(&body),
            );
            e.to_string()
        })
    }

    /// 最新安装包元信息
    pub fn get_app_latest(&self) -> Result<AppLatest, String> {
        let body = self.public_get("/api/public/app/latest", "查询应用最新版")?;
        let url = format!("{}/api/public/app/latest", self.base());
        serde_json::from_slice(&body).map_err(|e| {
            diag::parse_failure(
                "net",
                "查询应用最新版",
                &url,
                &e,
                &String::from_utf8_lossy(&body),
            );
            e.to_string()
        })
    }

    /// 换取票据并拼出完整下载 URL(响应里的 url 是相对路径)。
    /// `query` 带 `?` 前缀(与前端 `urlObj.search` 约定一致),签发时原样拼接。
    /// 下载地址用**签发票据的那条线路**拼接：票据是实例级凭证，换域名可能失效。
    fn issue_ticket(&self, path: &str, query: &str) -> Result<String, String> {
        let body = serde_json::json!({ "path": path, "query": query }).to_string();
        let (status, resp, base) =
            self.signed_request("POST", "/api/download/ticket", Some(body.as_bytes()))?;
        let ticket_url = format!("{base}/api/download/ticket");
        if status != 200 {
            if status != 403 {
                diag::http_failure(
                    "net",
                    "申请下载票据",
                    &ticket_url,
                    status,
                    &String::from_utf8_lossy(&resp),
                );
            }
            return Err(format!("ticket HTTP {status}"));
        }
        #[derive(Deserialize)]
        struct Out {
            #[serde(default)]
            url: String,
        }
        let out: Out = serde_json::from_slice(&resp).map_err(|e| {
            diag::parse_failure(
                "net",
                "解析下载票据",
                &ticket_url,
                &e,
                &String::from_utf8_lossy(&resp),
            );
            e.to_string()
        })?;
        if !out.url.starts_with('/') {
            diag::error(
                "net",
                format!(
                    "下载票据响应异常: path={path} query={query} url={}",
                    diag::redact_url(&out.url)
                ),
            );
            return Err("票据响应异常".to_string());
        }
        Ok(format!("{base}{}", out.url))
    }

    /// 语言包直装:票据换指定版本的 TFA zip 快照。
    /// `version` 为空时退回 current 数据(仅兼容旧调用)。
    pub fn issue_ticket_export_all(&self, language: &str, version: &str) -> Result<String, String> {
        let mut q = String::from("?format=tfa");
        let v = version.trim();
        if !v.is_empty() {
            q.push_str("&version=");
            q.push_str(&urlencode(v));
        }
        self.issue_ticket(&format!("/api/Language/export/all/{language}"), &q)
    }

    /// 流式下载到 `dest`:仅接受 200;`expected_size > 0` 时校验大小;
    /// 同时流式计算 SHA-256(小写 hex)。`progress` 回调给出**字节级**进度（含 MB 文案）。
    /// 全部通过才落盘成功;任何失败会删除残留文件。
    ///
    /// 线路切换：字体等官方域名的普通下载失败时会改写到另一条线路重试一次；
    /// **带 `ticket=` 的票据下载不重试**——票据是后端内存里的一次性凭证，验票即失效，
    /// 换线路重下必然 403，需要换线路时应由上层重新签发票据。
    pub fn download(
        &self,
        url: &str,
        dest: &Path,
        expected_size: i64,
        mut progress: Option<&mut dyn FnMut(DownloadProgress)>,
    ) -> Result<String, String> {
        let one_shot = url.contains("ticket=");
        // 大文件下载最吃线路速度：先确保测速结果是最新的
        crate::speedtest::ensure(&self.key);
        let mut targets: Vec<(usize, String)> = Vec::new();
        for idx in endpoints::try_order(&self.key, self.bases.len()) {
            let base = endpoints::at(&self.bases, idx);
            match endpoints::rehost(url, &base) {
                Some(t) => targets.push((idx, t)),
                None => {
                    targets.clear();
                    targets.push((idx, url.to_string()));
                    break;
                }
            }
        }
        if one_shot {
            targets.truncate(1);
        }

        let mut last_err = String::from("下载失败");
        for (idx, target) in targets {
            let base = endpoints::at(&self.bases, idx);
            // 每轮重新借用回调：`Option<&mut dyn FnMut>` 不能跨迭代复用同一个可变借用
            let cb: Option<&mut dyn FnMut(DownloadProgress)> = match progress.as_mut() {
                Some(p) => Some(&mut **p),
                None => None,
            };
            match self.download_once(&base, &target, dest, expected_size, cb) {
                Ok(sha) => {
                    endpoints::remember(&self.key, idx);
                    return Ok(sha);
                }
                Err(LineErr::Fatal(e)) => return Err(e),
                Err(LineErr::Switch(e)) => {
                    if !one_shot {
                        diag::warn(
                            "download",
                            format!(
                                "下载在 {base} 失败，尝试备用线路 url={}",
                                diag::redact_url(&target)
                            ),
                        );
                    }
                    last_err = e;
                }
            }
        }
        Err(last_err)
    }

    fn download_once(
        &self,
        base: &str,
        url: &str,
        dest: &Path,
        expected_size: i64,
        mut progress: Option<&mut dyn FnMut(DownloadProgress)>,
    ) -> Result<String, LineErr> {
        let started = std::time::Instant::now();
        diag::debug(
            "download",
            format!(
                "开始 url={} dest={} expected={expected_size}",
                diag::redact_url(url),
                dest.display()
            ),
        );
        let resp = self
            .http
            .get(url)
            .header("Origin", base)
            .send()
            .map_err(|e| LineErr::Switch(diag::net_failure("download", "下载", url, &e)))?;
        if resp.status().as_u16() != 200 {
            let status = resp.status().as_u16();
            let body = resp.text().unwrap_or_default();
            diag::http_failure("download", "下载", url, status, &body);
            let msg = format!("download HTTP {status}");
            return Err(if is_gateway_status(status) {
                LineErr::Switch(msg)
            } else {
                LineErr::Fatal(msg)
            });
        }
        let total = resp.content_length().map(|v| v as i64).unwrap_or(-1);
        // 200 + text/html 通常是 WAF/登录页/维护页假成功：后续 zip/摘要校验会失败，
        // 但先留一条明线，避免只看到「不是有效的 zip」猜不到原因。
        if let Some(ct) = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
        {
            if ct.to_ascii_lowercase().starts_with("text/html") {
                diag::warn(
                    "download",
                    format!(
                        "下载响应是网页而不是文件（可能被 WAF/登录页拦截） url={} content_type={ct}",
                        diag::redact_url(url)
                    ),
                );
            }
        }
        let mut reader = resp;
        let mut f = std::fs::File::create(dest).map_err(|e| {
            diag::error(
                "download",
                format!("创建下载文件失败 dest={} err={e}", dest.display()),
            );
            LineErr::Fatal(e.to_string())
        })?;
        let mut hasher = Sha256::new();
        let mut written: i64 = 0;
        let mut last_pct: i64 = -1;
        let mut last_emit: u64 = 0;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    let _ = std::fs::remove_file(dest);
                    diag::error(
                        "download",
                        format!(
                            "读取下载流中断 url={} 已写 {written} 字节 err={e}",
                            diag::redact_url(url)
                        ),
                    );
                    // 读到一半断流：多半是线路问题，换另一条重下
                    return Err(LineErr::Switch(e.to_string()));
                }
            };
            hasher.update(&buf[..n]);
            if let Err(e) = std::io::Write::write_all(&mut f, &buf[..n]) {
                let _ = std::fs::remove_file(dest);
                diag::error(
                    "download",
                    format!(
                        "写盘失败 dest={} 已写 {written} 字节 err={e}",
                        dest.display()
                    ),
                );
                return Err(LineErr::Fatal(e.to_string()));
            }
            written += n as i64;
            // 进度回调：整数百分比变化、未知总长时每跨 1 MiB、以及到达终点时各报一次，
            // 既能画出顺滑的进度条，又不会每个 64 KiB 块都触发一次 UI 更新。
            if let Some(cb) = progress.as_mut() {
                let done = written.max(0) as u64;
                let total_u = u64::try_from(total).ok().filter(|t| *t > 0);
                let pct = total_u.map(|t| (done.saturating_mul(100) / t) as i64);
                let reached_end = total_u.is_some() && Some(done) == total_u;
                if pct != Some(last_pct) || reached_end || done.saturating_sub(last_emit) >= 1 << 20
                {
                    if let Some(p) = pct {
                        last_pct = p;
                    }
                    last_emit = done;
                    cb(DownloadProgress {
                        done,
                        total: total_u,
                    });
                }
            }
        }
        if let Err(e) = f.flush() {
            let _ = std::fs::remove_file(dest);
            diag::error(
                "download",
                format!("刷新下载文件失败 dest={} err={e}", dest.display()),
            );
            return Err(LineErr::Fatal(e.to_string()));
        }
        drop(f);
        if expected_size > 0 && written != expected_size {
            let _ = std::fs::remove_file(dest);
            diag::error(
                "download",
                format!(
                    "大小校验失败 url={} 下载 {written} 字节 预期 {expected_size}",
                    diag::redact_url(url)
                ),
            );
            return Err(LineErr::Fatal(format!(
                "大小校验失败: 下载 {written} 字节,预期 {expected_size}"
            )));
        }
        let sha = hex::encode(hasher.finalize());
        diag::debug(
            "download",
            format!(
                "完成 url={} bytes={written} sha={} 耗时={}ms",
                diag::redact_url(url),
                &sha[..sha.len().min(16)],
                started.elapsed().as_millis()
            ),
        );
        Ok(sha)
    }
}

/// 最小 URL 查询参数编码(与 Go `url.QueryEscape` 语义足够接近:保留 unreserved,其余 %XX)
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归:后端 InstallerInfoDto 的 string? 字段为 null 时(Go 版宽容),
    /// serde 曾直接报 invalid type: null → 「检查汉化」弹「无法连接更新服务器」。
    /// 现在必须落成空串正常解析。
    #[test]
    fn installer_info_tolerates_null_strings() {
        let body = br#"{
            "languageCode": "zh-Hans",
            "version": null,
            "isLatest": true,
            "supported": true,
            "available": false,
            "building": false,
            "fileName": null,
            "sizeBytes": 0,
            "builtAt": null,
            "sha256": null,
            "downloadUrl": null,
            "message": null
        }"#;
        let info: InstallerInfo = serde_json::from_slice(body).expect("null 字段应被宽容解析");
        assert!(info.version.is_empty());
        assert!(info.sha256.is_empty());
        assert!(info.download_url.is_empty());
        assert!(!info.available);

        // 正常响应不受影响
        let ok: InstallerInfo = serde_json::from_str(
            r#"{"version":"3.5.9","sha256":"abc","sizeBytes":1,"available":true,
                "building":false,"downloadUrl":"/x","message":"ok"}"#,
        )
        .unwrap();
        assert_eq!(ok.version, "3.5.9");
        assert_eq!(ok.sha256, "abc");
    }

    #[test]
    fn download_progress_labels() {
        let done = 12 * 1024 * 1024 + 300 * 1024;
        let total = 45 * 1024 * 1024;
        let pr = DownloadProgress {
            done,
            total: Some(total),
        };
        assert_eq!(pr.label(), "12.3 MB / 45.0 MB");
        assert!((pr.pct() - 27.3).abs() < 0.5, "pct={}", pr.pct());

        // 总长度未知：只报已下载字节，百分比交给不定态进度条
        let unknown = DownloadProgress { done, total: None };
        assert_eq!(unknown.label(), "12.3 MB");
        assert_eq!(unknown.pct(), 0.0);

        assert_eq!(format_mb(0), "0.00 MB");
        assert_eq!(format_mb(150 * 1024 * 1024), "150 MB");
        assert_eq!(format_mb(1024 * 1024), "1.00 MB");
    }

    // ---- 线路回落（.com 失败 → .cn） ----

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::Arc;

    const INIT_OK: &str = r#"{"sessionId":"sess_test","secret":"c2VjcmV0"}"#;
    const INFO_OK: &str = r#"{"version":"3.6.3","sizeBytes":1,"available":true,"building":false}"#;

    /// 本机一个"必然拒绝连接"的地址：绑定后立刻释放端口
    fn dead_base() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        drop(l);
        format!("http://{a}")
    }

    /// 只按 path 回响应的处理器
    type Handler = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;
    /// 能看原始请求、并能附加响应头的处理器
    type RawHandler = Arc<dyn Fn(&str) -> (u16, String, String) + Send + Sync>;

    /// 极简 HTTP/1.1 假服务：每条连接读一次请求，按 path 回响应；返回 (base, 命中计数)
    fn fake_server(handler: Handler) -> (String, Arc<AtomicUsize>) {
        fake_server_full(Arc::new(move |req: &str| {
            let path = req
                .lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .unwrap_or("/");
            let (status, body) = handler(path);
            (status, String::new(), body)
        }))
    }

    /// 可检查原始请求头，也可给握手响应添加 Date/Age 等头。
    fn fake_server_full(handler: RawHandler) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                h.fetch_add(1, SeqCst);
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let (status, extra_headers, body) = handler(&req);
                let reason = match status {
                    200 => "OK",
                    403 => "Forbidden",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (base, hits)
    }

    fn ok_server(init: &'static str, info: &'static str) -> (String, Arc<AtomicUsize>) {
        fake_server(Arc::new(move |path: &str| {
            if path == "/api/auth/init-session" {
                (200, init.to_string())
            } else {
                (200, info.to_string())
            }
        }))
    }

    /// 主线路连不上 → 自动切到备用线路，并把备用线路记为当前线路
    #[test]
    fn fails_over_after_transport_error() {
        let dead = dead_base();
        let (backup, hits) = ok_server(INIT_OK, INFO_OK);
        let c = Client::with_bases("failover:transport", vec![dead, backup.clone()]);
        let info = c.get_info("zh-Hans").expect("应切到备用线路成功");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(c.base(), backup, "成功后应记住备用线路");
        assert!(hits.load(SeqCst) >= 2, "备用线路应收到握手 + 签名请求");
    }

    /// 网关 503 也算线路故障：换线路
    #[test]
    fn fails_over_after_gateway_503() {
        let (primary, primary_hits) = fake_server(Arc::new(|_| (503, "{}".to_string())));
        let (backup, _) = ok_server(INIT_OK, INFO_OK);
        let c = Client::with_bases("failover:503", vec![primary, backup.clone()]);
        let info = c.get_info("zh-Hans").expect("应切到备用线路成功");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(c.base(), backup);
        assert_eq!(primary_hits.load(SeqCst), 1, "主线路只应被试探一次");
    }

    /// 500 是后端/业务错误，不该换线路（换线路也不会变好）
    #[test]
    fn server_error_does_not_fail_over() {
        let (primary, _) = fake_server(Arc::new(|_| (500, r#"{"message":"boom"}"#.to_string())));
        let (backup, backup_hits) = fake_server(Arc::new(|_| (200, INFO_OK.to_string())));
        let c = Client::with_bases("no-failover:500", vec![primary, backup]);
        let err = c.get_info("zh-Hans").unwrap_err();
        assert!(err.contains("500"), "err={err}");
        assert_eq!(backup_hits.load(SeqCst), 0, "500 不应触发换线路");
    }

    /// 403 只在本线路上重建会话重试一次；重试成功后不再切换线路
    #[test]
    fn forbidden_retries_once_on_same_line() {
        let gets = Arc::new(AtomicUsize::new(0));
        let g = Arc::clone(&gets);
        let (srv, hits) = fake_server(Arc::new(move |path: &str| {
            if path == "/api/auth/init-session" {
                return (200, INIT_OK.to_string());
            }
            if g.fetch_add(1, SeqCst) == 0 {
                (403, r#"{"message":"Timestamp expired"}"#.to_string())
            } else {
                (200, INFO_OK.to_string())
            }
        }));
        let c = Client::with_bases("retry:403", vec![srv]);
        let info = c.get_info("zh-Hans").expect("重建会话后应成功");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(gets.load(SeqCst), 2, "首次 403 + 重试一次");
        assert_eq!(hits.load(SeqCst), 4, "握手、GET、再握手、再 GET");
    }

    fn header<'a>(request: &'a str, name: &str) -> &'a str {
        request
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case(name).then_some(value.trim())
            })
            .unwrap_or_else(|| panic!("缺少请求头 {name}"))
    }

    #[test]
    fn server_time_wins_over_local_clock() {
        let local_sec = wall_now_ms().unwrap().div_euclid(1000);
        let server_sec = local_sec + 300;
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&requests);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                return (
                    200,
                    "Date: Fri, 04 Dec 2026 15:38:45 GMT\r\n".to_string(),
                    format!(
                        r#"{{"sessionId":"sess_test","secret":"c2VjcmV0","serverTime":{server_sec},"refreshIn":480}}"#
                    ),
                );
            }
            captured.lock().unwrap().push(req.to_string());
            (200, String::new(), INFO_OK.to_string())
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        let requests = requests.lock().unwrap();
        let req = &requests[0];
        let ts: i64 = header(req, "X-Timestamp").parse().unwrap();
        assert!((ts - server_sec).abs() <= 3, "ts={ts} server={server_sec}");
        assert!((ts - local_sec).abs() >= 295);
        let nonce = header(req, "X-Nonce");
        let path = req
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap();
        let raw = format!("GET\n{path}\n\n{ts}\n{nonce}");
        let mut mac = HmacSha256::new_from_slice(b"secret").unwrap();
        mac.update(raw.as_bytes());
        let expected =
            base64::engine::general_purpose::STANDARD.encode(mac.finalize().into_bytes());
        assert_eq!(header(req, "X-Signature"), expected);
    }

    #[test]
    fn date_header_fallback() {
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&requests);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                return (
                    200,
                    "Date: Fri, 04 Dec 2026 15:38:45 GMT\r\n".to_string(),
                    INIT_OK.to_string(),
                );
            }
            captured.lock().unwrap().push(req.to_string());
            (200, String::new(), INFO_OK.to_string())
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        let date_sec = chrono::DateTime::parse_from_rfc2822("Fri, 04 Dec 2026 15:38:45 GMT")
            .unwrap()
            .timestamp();
        let requests = requests.lock().unwrap();
        let ts: i64 = header(&requests[0], "X-Timestamp").parse().unwrap();
        assert!((ts - date_sec).abs() <= 3, "ts={ts} date={date_sec}");
        assert_eq!(c.base(), base);
    }

    #[test]
    fn lenient_server_time() {
        let date_sec = chrono::DateTime::parse_from_rfc2822("Fri, 04 Dec 2026 15:38:45 GMT")
            .unwrap()
            .timestamp();
        for sample in [
            r#""1764862725""#,
            "1764862725000",
            "-1",
            "1764862725.5",
            "null",
            "9223372036854775808",
        ] {
            let init =
                format!(r#"{{"sessionId":"sess_test","secret":"c2VjcmV0","serverTime":{sample}}}"#);
            let seen = Arc::new(Mutex::new(Vec::<String>::new()));
            let captured = Arc::clone(&seen);
            let (base, _) = fake_server_full(Arc::new(move |req| {
                if req.starts_with("POST /api/auth/init-session ") {
                    (
                        200,
                        "Date: Fri, 04 Dec 2026 15:38:45 GMT\r\n".to_string(),
                        init.clone(),
                    )
                } else {
                    captured.lock().unwrap().push(req.to_string());
                    (200, String::new(), INFO_OK.to_string())
                }
            }));
            Client::new(&base).get_info("zh-Hans").unwrap();
            let seen = seen.lock().unwrap();
            let ts: i64 = header(&seen[0], "X-Timestamp").parse().unwrap();
            assert!((ts - date_sec).abs() <= 3, "sample={sample} ts={ts}");
        }
    }

    #[test]
    fn no_time_source_falls_back_to_local() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&seen);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                (200, String::new(), INIT_OK.to_string())
            } else {
                captured.lock().unwrap().push(req.to_string());
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        Client::new(&base).get_info("zh-Hans").unwrap();
        let seen = seen.lock().unwrap();
        let ts: i64 = header(&seen[0], "X-Timestamp").parse().unwrap();
        assert!((ts - wall_now_ms().unwrap().div_euclid(1000)).abs() <= 5);
    }

    #[test]
    fn recover_only_on_known_messages() {
        for message in ["Timestamp expired", "Session expired or invalid"] {
            let handshakes = Arc::new(AtomicUsize::new(0));
            let hs = Arc::clone(&handshakes);
            let gets = Arc::new(Mutex::new(Vec::<String>::new()));
            let captured = Arc::clone(&gets);
            let msg = message.to_string();
            let (base, _) = fake_server_full(Arc::new(move |req| {
                if req.starts_with("POST /api/auth/init-session ") {
                    hs.fetch_add(1, SeqCst);
                    return (200, String::new(), INIT_OK.to_string());
                }
                let mut seen = captured.lock().unwrap();
                seen.push(req.to_string());
                if seen.len() == 1 {
                    (403, String::new(), format!(r#"{{"message":"{msg}"}}"#))
                } else {
                    (200, String::new(), INFO_OK.to_string())
                }
            }));
            Client::new(&base).get_info("zh-Hans").unwrap();
            let gets = gets.lock().unwrap();
            assert_eq!(handshakes.load(SeqCst), 2, "message={message}");
            assert_eq!(gets.len(), 2, "message={message}");
            assert_ne!(header(&gets[0], "X-Nonce"), header(&gets[1], "X-Nonce"));
        }
        for message in ["Nonce reused", "Origin not allowed", "Invalid signature"] {
            let gets = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&gets);
            let msg = message.to_string();
            let (base, hits) = fake_server(Arc::new(move |path| {
                if path == "/api/auth/init-session" {
                    return (200, INIT_OK.to_string());
                }
                count.fetch_add(1, SeqCst);
                (403, format!(r#"{{"message":"{msg}"}}"#))
            }));
            let err = Client::new(&base).get_info("zh-Hans").unwrap_err();
            assert!(err.contains("403"));
            assert_eq!(gets.load(SeqCst), 1, "message={message}");
            assert_eq!(hits.load(SeqCst), 2);
        }
    }

    #[test]
    fn ticket_post_rebuilds_signature_after_403() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let posts = Arc::new(Mutex::new(Vec::<String>::new()));
        let captured = Arc::clone(&posts);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                hs.fetch_add(1, SeqCst);
                return (200, String::new(), INIT_OK.to_string());
            }
            let mut seen = captured.lock().unwrap();
            seen.push(req.to_string());
            if seen.len() == 1 {
                (
                    403,
                    String::new(),
                    r#"{"message":"Session expired or invalid"}"#.to_string(),
                )
            } else {
                (
                    200,
                    String::new(),
                    r#"{"url":"/api/download/file?ticket=abc"}"#.to_string(),
                )
            }
        }));
        let url = Client::new(&base)
            .issue_ticket_export_all("zh-Hans", "3.6.3")
            .unwrap();
        assert_eq!(url, format!("{base}/api/download/file?ticket=abc"));
        assert_eq!(handshakes.load(SeqCst), 2);
        let posts = posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert!(posts
            .iter()
            .all(|req| req.starts_with("POST /api/download/ticket ")));
        assert_ne!(header(&posts[0], "X-Nonce"), header(&posts[1], "X-Nonce"));
        assert_ne!(
            header(&posts[0], "X-Signature"),
            header(&posts[1], "X-Signature")
        );
    }

    #[test]
    fn calibrate_midpoint_and_wall_jump() {
        let sent = Instant::now();
        let recv = sent.checked_add(Duration::from_millis(5)).unwrap();
        let clock = calibrate(1_000, sent, recv, 1_005, 2_000, ClockSource::ServerTime).unwrap();
        assert_eq!(clock.anchor_mono, sent + Duration::from_millis(2));
        assert_eq!(clock.wall_at_sample_ms, 1_002);
        assert_eq!(clock.offset_ms, 998);
        assert_eq!(clock.anchor_server_ms, 2_000);
        assert!(calibrate(1_000, sent, recv, 4_000, 2_000, ClockSource::ServerTime).is_none());
        assert!(calibrate(
            1_000,
            sent,
            sent + Duration::from_millis(10_001),
            11_001,
            2_000,
            ClockSource::ServerTime
        )
        .is_none());
        assert!(calibrate(
            i64::MAX,
            sent,
            recv,
            i64::MAX,
            i64::MAX,
            ClockSource::ServerTime
        )
        .is_none());
        assert!(calibrate(
            i64::MIN,
            sent,
            recv,
            i64::MIN,
            i64::MAX,
            ClockSource::ServerTime
        )
        .is_none());
    }

    #[test]
    fn deadline_and_time_field_boundaries() {
        assert_eq!(session_deadlines(1_000_000, Some(480), None).0, 1_480_000);
        assert_eq!(session_deadlines(1_000_000, None, None).0, 1_300_000);
        assert_eq!(session_deadlines(1_000_000, Some(0), None).0, 1_300_000);
        assert_eq!(session_deadlines(1_000_000, Some(3601), None).0, 1_300_000);
        let (refresh, expires) = session_deadlines(1_000_000, Some(480), Some(1_300_000));
        assert_eq!(refresh, 1_480_000);
        assert_eq!(effective_deadline_ms(refresh, expires), 1_270_000);
        let (refresh, expires) = session_deadlines(1_000_000, None, Some(1_600_000));
        assert_eq!(effective_deadline_ms(refresh, expires), 1_570_000);
        let (refresh, expires) = session_deadlines(1_000_000, Some(480), Some(2_000_000));
        assert_eq!(effective_deadline_ms(refresh, expires), 1_480_000);
        let sample = serde_json::json!("2026-12-04T15:48:52.7690376+00:00");
        assert_eq!(
            parse_expires_at(&sample),
            Some(
                chrono::DateTime::parse_from_rfc3339(sample.as_str().unwrap())
                    .unwrap()
                    .timestamp_millis()
            )
        );
        assert_eq!(
            parse_server_time(&serde_json::json!(1_577_836_800)),
            Some(1_577_836_800_000)
        );
        assert_eq!(
            parse_server_time(&serde_json::json!(4_102_444_800_i64)),
            Some(4_102_444_800_000)
        );
        assert_eq!(
            parse_server_time(&serde_json::json!(4_102_444_801_i64)),
            None
        );
    }

    #[test]
    fn cached_handshake_retries_once() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                let n = hs.fetch_add(1, SeqCst);
                let extra = if n == 0 { "Age: 1\r\n" } else { "" };
                (200, extra.to_string(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        Client::new(&base).get_info("zh-Hans").unwrap();
        assert_eq!(handshakes.load(SeqCst), 2);
    }

    /// 一条线路的握手样本持续不可信（被缓存/过慢）时，换备用线路而不是整体失败
    #[test]
    fn cached_handshake_switches_line() {
        let (primary, primary_hits) = fake_server_full(Arc::new(|req| {
            if req.starts_with("POST /api/auth/init-session ") {
                (200, "Age: 1\r\n".to_string(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        let (backup, _) = ok_server(INIT_OK, INFO_OK);
        let c = Client::with_bases("cached-handshake:switch", vec![primary, backup.clone()]);
        let info = c.get_info("zh-Hans").expect("应切到备用线路");
        assert_eq!(info.version, "3.6.3");
        assert_eq!(c.base(), backup);
        assert_eq!(primary_hits.load(SeqCst), 2, "每条线路的样本重取一次");
    }

    #[test]
    fn concurrent_requests_share_handshake() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server(Arc::new(move |path| {
            if path == "/api/auth/init-session" {
                hs.fetch_add(1, SeqCst);
                std::thread::sleep(Duration::from_millis(80));
                (200, INIT_OK.to_string())
            } else {
                (200, INFO_OK.to_string())
            }
        }));
        let client = Arc::new(Client::new(&base));
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let c = Arc::clone(&client);
                let b = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    b.wait();
                    c.get_info("zh-Hans").unwrap();
                })
            })
            .collect();
        barrier.wait();
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(handshakes.load(SeqCst), 1);
    }

    #[test]
    fn repeated_timestamp_403_enters_cooldown() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let gets = Arc::new(AtomicUsize::new(0));
        let g = Arc::clone(&gets);
        let (base, _) = fake_server(Arc::new(move |path| {
            if path == "/api/auth/init-session" {
                hs.fetch_add(1, SeqCst);
                (200, INIT_OK.to_string())
            } else {
                g.fetch_add(1, SeqCst);
                (403, r#"{"message":"Timestamp expired"}"#.to_string())
            }
        }));
        let c = Client::new(&base);
        assert!(c.get_info("zh-Hans").unwrap_err().contains("403"));
        assert_eq!(handshakes.load(SeqCst), 2);
        assert_eq!(gets.load(SeqCst), 2);
        let err = c.get_info("zh-Hans").unwrap_err();
        assert!(err.contains("冷却"), "err={err}");
        assert_eq!(handshakes.load(SeqCst), 2);
        assert_eq!(gets.load(SeqCst), 3);
    }

    /// 会话期限已过（长时间空闲 / 期限到达）→ 下一次请求重新握手
    #[test]
    fn stale_session_rehandshakes() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                hs.fetch_add(1, SeqCst);
                (200, String::new(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        {
            let mut g = c.lock_session();
            if let Some(s) = g.as_mut() {
                s.refresh_deadline_ms = 0; // 期限已过
            }
        }
        c.get_info("zh-Hans").unwrap();
        assert_eq!(handshakes.load(SeqCst), 2, "过期会话应重新握手");
    }

    /// 运行中本机时钟被拨动（墙钟与单调锚点偏离 >30s）→ 下一次请求触发重校准
    #[test]
    fn wall_clock_jump_triggers_recalibration() {
        let handshakes = Arc::new(AtomicUsize::new(0));
        let hs = Arc::clone(&handshakes);
        let (base, _) = fake_server_full(Arc::new(move |req| {
            if req.starts_with("POST /api/auth/init-session ") {
                hs.fetch_add(1, SeqCst);
                (200, String::new(), INIT_OK.to_string())
            } else {
                (200, String::new(), INFO_OK.to_string())
            }
        }));
        let c = Client::new(&base);
        c.get_info("zh-Hans").unwrap();
        {
            let mut g = c.lock_session();
            if let Some(s) = g.as_mut() {
                // 模拟系统时间被拨动：墙钟相对服务器锚点偏移 5 分钟
                s.clock.offset_ms += 300_000;
            }
        }
        c.get_info("zh-Hans").unwrap();
        assert_eq!(handshakes.load(SeqCst), 2, "墙钟跳变应触发重新校准");
    }

    #[test]
    fn freshness_checks_expiry_and_wall_drift() {
        let wall = wall_now_ms().unwrap();
        let base_clock = Clock {
            anchor_server_ms: wall + 300_000,
            anchor_mono: Instant::now(),
            offset_ms: 300_000,
            source: ClockSource::ServerTime,
            wall_at_sample_ms: wall,
        };
        let mut session = Session {
            id: "s".into(),
            secret: b"secret".to_vec(),
            base: "http://example.invalid".into(),
            clock: base_clock,
            refresh_deadline_ms: wall + 600_000,
            expires_at_ms: None,
        };
        assert!(session.is_fresh());
        session.expires_at_ms = Some(wall + 300_020);
        assert!(!session.is_fresh(), "距到期不足 30 秒时应预刷新");
        session.expires_at_ms = None;
        session.clock.offset_ms += 31_000;
        assert!(!session.is_fresh(), "墙钟与单调锚点偏离应触发重校准");
        session.clock.source = ClockSource::LocalFallback;
        session.clock.anchor_server_ms = wall;
        session.clock.offset_ms = 0;
        assert!(session.is_fresh(), "本机降级也应用相同漂移检查");
    }

    #[test]
    fn late_403_keeps_new_session() {
        let base = "http://127.0.0.1:1".to_string();
        let client = Client::with_bases("late-403", vec![base.clone()]);
        let wall = wall_now_ms().unwrap();
        *client.lock_session() = Some(Session {
            id: "new".into(),
            secret: b"secret".to_vec(),
            base,
            clock: Clock {
                anchor_server_ms: wall,
                anchor_mono: Instant::now(),
                offset_ms: 0,
                source: ClockSource::LocalFallback,
                wall_at_sample_ms: wall,
            },
            refresh_deadline_ms: wall + 300_000,
            expires_at_ms: None,
        });
        client.reset_if_id("old");
        assert_eq!(client.lock_session().as_ref().unwrap().id, "new");
    }

    #[test]
    fn unrelated_403_body_is_bounded_and_marked() {
        let body = format!(r#"{{"message":"{}"}}"#, "x".repeat(5000));
        let (base, hits) = fake_server(Arc::new(move |path| {
            if path == "/api/auth/init-session" {
                (200, INIT_OK.to_string())
            } else {
                (403, body.clone())
            }
        }));
        let (status, response, _) = Client::new(&base)
            .signed_request("GET", "/api/Language/installer/info/zh-Hans", None)
            .unwrap();
        assert_eq!(status, 403);
        assert_eq!(response.len(), 4096);
        assert!(response.ends_with(b"...[truncated]"));
        assert_eq!(hits.load(SeqCst), 2, "非目标 403 不能重试");
    }
}
