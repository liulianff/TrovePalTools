//! 落盘诊断日志（排查用户报障用）。
//!
//! GUI 版是 `windows_subsystem = "windows"`，stdout/stderr 在用户机器上根本看不到，
//! 于是 `let _ = foo()` 的失败等于石沉大海——用户报「拖入没反应 / 连不上 / 下载失败」
//! 时无从下手。这里提供唯一的落盘通道：
//!
//! ```text
//! %LOCALAPPDATA%\TrovePalTools\gpui.log         当前日志
//! %LOCALAPPDATA%\TrovePalTools\gpui.log.1       上一份（超过 2MB 时轮转）
//! ```
//!
//! 设计取舍：
//! - **只求排障，不做审计**：单进程锁串行写，追加模式；超过 [`MAX_BYTES`] 把当前
//!   文件改名为 `.1`（旧的 `.1` 覆盖），保留上一轮错误现场，不会像旧实现那样整份删掉。
//! - **时间带日期与毫秒**（本地时区），跨天也能对上用户描述的「昨天几点」。
//! - **写日志本身失败一律静默**：日志不能变成第二个故障点。
//! - 级别由环境变量 `TROVEPAL_LOG` 控制（`error|warn|info|debug`，默认 `info`）。
//! - 测试（`cfg(test)`）写到系统临时目录，避免 `cargo test` 往用户日志里灌假错误。
//!
//! 记录范围（调用点见各模块）：
//! 网络请求失败与归类（DNS/连接/超时/TLS/代理/HTTP 状态/响应体片段/JSON 解析）、
//! 汉化更新各阶段、模组下载与导入、字体下载、配置读写、自更新/自迁移、hosts 与
//! 验证码反代、UI 里所有 Danger/Warn 提示、以及 panic（进程崩溃现场）。

use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// 单个日志文件的大小上限（超过后轮转为 `gpui.log.1`）
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Read-only snapshot of the WinINET PAC URL used by the launch page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxyInfo {
    pac_url: Option<String>,
    pac_port: Option<u16>,
    pac_points_to_localhost: bool,
}

impl SystemProxyInfo {
    pub fn pac_url(&self) -> Option<&str> {
        self.pac_url.as_deref()
    }

    pub fn pac_port(&self) -> Option<u16> {
        self.pac_port
    }

    pub fn pac_points_to_localhost(&self) -> bool {
        self.pac_points_to_localhost
    }
}

/// 日志条目级别。数值只用于与阈值比较，越小越严重。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 0,
    Warn = 1,
    Info = 2,
    Debug = 3,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        }
    }
}

/// 串行写锁：避免多线程把同一行写花，也让「检查大小 → 轮转 → 追加」不打架。
///
/// panic 钩子用 `try_lock`：万一 panic 发生在持锁写日志时，绝不能在钩子里再等锁。
static WRITE_LOCK: Mutex<()> = Mutex::new(());
/// 记录当前进程已经探测过网络环境的 host，避免每次失败都做 DNS/TCP 探测。
static NET_PROBED: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// `gpui.log` 的写入计数（只用于测试/诊断，不参与业务）。
static WRITES: AtomicU64 = AtomicU64::new(0);

/// 当前日志文件路径。
///
/// 顺序：`TROVEPAL_LOG_FILE`（测试/调试显式指定）→ 应用数据目录 `gpui.log`。
/// 单元测试固定写系统临时目录，避免 `cargo test` 污染真实用户日志。
pub fn path() -> PathBuf {
    if let Some(p) = std::env::var_os("TROVEPAL_LOG_FILE") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    #[cfg(test)]
    {
        std::env::temp_dir()
            .join(format!("trovepal-diag-test-{}", std::process::id()))
            .join("gpui.log")
    }
    #[cfg(not(test))]
    {
        super::appdata::dir().join("gpui.log")
    }
}

/// 日志目录（设置页「打开日志目录」/报障取文件用）。
pub fn dir() -> PathBuf {
    path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn threshold() -> Level {
    static LEVEL: OnceLock<Level> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        match std::env::var("TROVEPAL_LOG")
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "error" => Level::Error,
            "warn" | "warning" => Level::Warn,
            "debug" => Level::Debug,
            _ => Level::Info,
        }
    })
}

fn enabled(level: Level) -> bool {
    level <= threshold()
}

/// 追加一条 `ERROR`。用于「功能失败、用户会看到错误」的场景。
pub fn error(scope: &str, msg: impl AsRef<str>) {
    write_entry(Level::Error, scope, msg.as_ref());
}

/// 追加一条 `WARN`。用于「失败但有兜底/可继续」的场景。
pub fn warn(scope: &str, msg: impl AsRef<str>) {
    write_entry(Level::Warn, scope, msg.as_ref());
}

/// 追加一条 `INFO`。用于记录关键流程节点（版本切换、状态迁移）。
pub fn info(scope: &str, msg: impl AsRef<str>) {
    write_entry(Level::Info, scope, msg.as_ref());
}

/// 追加一条 `DEBUG`。默认不落盘，`TROVEPAL_LOG=debug` 时用于排查高频细节。
pub fn debug(scope: &str, msg: impl AsRef<str>) {
    write_entry(Level::Debug, scope, msg.as_ref());
}

/// 兼容旧调用点：等价于 [`info`]。新代码请按语义用 `error`/`warn`/`info`。
pub fn note(scope: &str, msg: impl AsRef<str>) {
    info(scope, msg);
}

/// 上一次写入是否发生过轮转（仅测试断言用）。
#[cfg(test)]
fn writes() -> u64 {
    WRITES.load(Ordering::Relaxed)
}

fn write_entry(level: Level, scope: &str, msg: &str) {
    if !enabled(level) {
        return;
    }
    // 锁中毒（上一次写日志时 panic）也要继续写：排查崩溃时更需要日志。
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_locked(level, scope, msg);
    WRITES.fetch_add(1, Ordering::Relaxed);
}

/// 已持锁的写入：轮转 → 打开 → 追加一行。
fn write_locked(level: Level, scope: &str, msg: &str) {
    let p = path();
    rotate_if_needed(&p);
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
    else {
        return;
    };
    // 时间用本地时区且带日期：用户说「昨晚失败」时能直接对上。
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let scope = sanitize_scope(scope);
    let msg = msg.replace('\r', "");
    let body = msg.replace('\n', "\n                       "); // 续行对齐，异常栈更易读
    let line = format!("{ts} [{}] [{}] {}\n", level.tag(), scope, body);
    let _ = f.write_all(line.as_bytes());
}

/// 超过上限：`gpui.log` → `gpui.log.1`（覆盖更旧的 `.1`），保留上一轮现场。
fn rotate_if_needed(p: &PathBuf) {
    let Ok(meta) = std::fs::metadata(p) else {
        return;
    };
    if meta.len() <= MAX_BYTES {
        return;
    }
    // 只轮转标准文件名；`TROVEPAL_LOG_FILE` 指定的自定义文件保持原样追加。
    if !p
        .extension()
        .map(|e| e.eq_ignore_ascii_case("log"))
        .unwrap_or(false)
    {
        return;
    }
    let old = p.with_extension("log.1");
    let _ = std::fs::remove_file(&old);
    let _ = std::fs::rename(p, &old);
}

/// 把 scope 里的方括号/换行清掉，保证前缀格式稳定。
fn sanitize_scope(scope: &str) -> String {
    scope
        .chars()
        .map(|c| {
            if c.is_control() || c == '[' || c == ']' {
                '_'
            } else {
                c
            }
        })
        .take(24)
        .collect()
}

/// 安装 panic 钩子：把崩溃现场（线程、位置、消息、可选回溯）写进日志，再交给原钩子。
///
/// GPUI 版本没有 `catch_unwind`，panic 会直接静默结束进程；没有这一步，「闪退」
/// 在日志里一个字都不会有。回溯默认关闭（release 已 strip，符号意义有限），
/// `TROVEPAL_LOG_BACKTRACE=1` 时输出。
pub fn install_panic_hook() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current()
                .name()
                .map(|s| s.to_string())
                .unwrap_or_else(|| "unnamed".to_string());
            let at = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown".to_string());
            let payload = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "<non-string panic payload>".to_string());
            let backtrace = if std::env::var("TROVEPAL_LOG_BACKTRACE").as_deref() == Ok("1") {
                format!(
                    "\nbacktrace:\n{}",
                    std::backtrace::Backtrace::force_capture()
                )
            } else {
                String::new()
            };
            // 用 try_lock：panic 可能正发生在持锁写日志的路径上，这里绝不能阻塞。
            // 即使锁已中毒也要写入（into_inner），否则崩溃现场会丢。
            let guard = match WRITE_LOCK.try_lock() {
                Ok(g) => Some(g),
                Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            if guard.is_some() {
                write_locked(
                    Level::Error,
                    "panic",
                    &format!("thread={thread} at={at} payload={payload}{backtrace}"),
                );
            }
            drop(guard);
            previous(info);
        }));
    });
}

/// 启动环境头：版本、进程、路径、系统、是否管理员、代理环境变量。
///
/// 只写一次，放在 `main()` 最开头，保证即使后续 bootstrap 失败也有最基本的上下文。
pub fn session_start(app_version: &str) {
    info(
        "app",
        format!(
            "===== 启动 v{} pid={} =====",
            app_version,
            std::process::id()
        ),
    );
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "?".to_string());
    info(
        "env",
        format!(
            "exe={exe} data={} os={} arch={}",
            super::appdata::dir().to_string_lossy(),
            std::env::consts::OS,
            std::env::consts::ARCH
        ),
    );
    let proxies: Vec<String> = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"]
        .into_iter()
        .filter_map(|k| {
            std::env::var(k)
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| format!("{k}={v}"))
        })
        .collect();
    let system_proxy = system_proxy_summary();
    info(
        "env",
        format!(
            "admin={} proxy_env=[{}] system_proxy={}",
            super::native::is_elevated(),
            proxies.join("; "),
            system_proxy
        ),
    );
    info(
        "app",
        "日志级别可用 TROVEPAL_LOG=error|warn|info|debug 调整",
    );
}

/// 读取 WinINET 系统代理（很多「连不上」其实是系统代理/加速器残留导致的）。
/// 读不到就返回 `-`，绝不报错。
#[cfg(windows)]
fn system_proxy_summary() -> String {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings")
    else {
        return "-".to_string();
    };
    let enabled: u32 = key.get_value("ProxyEnable").unwrap_or(0);
    if enabled == 0 {
        let auto: String = key.get_value("AutoConfigURL").unwrap_or_default();
        return if auto.is_empty() {
            "off".to_string()
        } else {
            format!("pac={auto}")
        };
    }
    let server: String = key.get_value("ProxyServer").unwrap_or_default();
    let bypass: String = key.get_value("ProxyOverride").unwrap_or_default();
    format!("on server={server} bypass={bypass}")
}

#[cfg(not(windows))]
fn system_proxy_summary() -> String {
    "-".to_string()
}

/// Return a structured, read-only WinINET PAC snapshot; `None` means it could not be read.
#[cfg(windows)]
pub fn system_proxy_snapshot() -> Option<SystemProxyInfo> {
    use std::io::ErrorKind;
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let key = match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings")
    {
        Ok(key) => key,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Some(SystemProxyInfo::default());
        }
        Err(_) => return None,
    };
    let pac_url = match key.get_value::<String, _>("AutoConfigURL") {
        Ok(url) if !url.trim().is_empty() => Some(url.trim().to_string()),
        Ok(_) => None,
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(_) => return None,
    };
    let (pac_port, pac_points_to_localhost) = pac_url
        .as_deref()
        .map(pac_endpoint)
        .unwrap_or((None, false));

    Some(SystemProxyInfo {
        pac_url,
        pac_port,
        pac_points_to_localhost,
    })
}

#[cfg(not(windows))]
pub fn system_proxy_snapshot() -> Option<SystemProxyInfo> {
    None
}

fn pac_endpoint(url: &str) -> (Option<u16>, bool) {
    use std::net::IpAddr;

    let Some((scheme, rest)) = url.split_once("://") else {
        return (None, false);
    };
    let authority = rest
        .split(|ch| matches!(ch, '/' | '?' | '#'))
        .next()
        .unwrap_or_default()
        .rsplit_once('@')
        .map(|(_, authority)| authority)
        .unwrap_or_else(|| {
            rest.split(|ch| matches!(ch, '/' | '?' | '#'))
                .next()
                .unwrap_or_default()
        });
    if authority.is_empty() {
        return (None, false);
    }

    let (host, explicit_port, has_explicit_port) =
        if let Some(bracketed) = authority.strip_prefix('[') {
            let Some((host, suffix)) = bracketed.split_once(']') else {
                return (None, false);
            };
            let (port, has_port) = if let Some(port) = suffix.strip_prefix(':') {
                (port.parse::<u16>().ok(), true)
            } else if suffix.is_empty() {
                (None, false)
            } else {
                (None, true)
            };
            (host, port, has_port)
        } else if let Some((host, port)) = authority.rsplit_once(':') {
            if host.contains(':') {
                (authority, None, false)
            } else {
                (host, port.parse::<u16>().ok(), true)
            }
        } else {
            (authority, None, false)
        };
    let local = host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    let port = if has_explicit_port {
        explicit_port
    } else {
        match scheme.to_ascii_lowercase().as_str() {
            "http" => Some(80),
            "https" => Some(443),
            _ => None,
        }
    };
    (port, local)
}

/// 记录一次网络请求失败，返回给调用方继续当 `Err` 文案用。
///
/// `action` 是人话动作（「检查汉化」「下载模组」），`url` 会被脱敏（去掉票据等
/// 敏感 query），`e` 会被归类成 dns / connect / timeout / tls / proxy 等，
/// 便于一眼看出「是没网、DNS 污染、证书、还是被代理拦了」。
pub fn net_failure(scope: &str, action: &str, url: &str, e: &reqwest::Error) -> String {
    let kind = classify_reqwest(e);
    let redacted = redact_url(url);
    // reqwest 的 Display 里带完整 URL（含票据），日志里统一脱敏。
    let detail = redact_text(&error_chain(e));
    error(
        scope,
        format!("{action}失败 kind={kind} url={redacted} err={detail}"),
    );
    if matches!(kind, "dns" | "connect" | "timeout" | "tls" | "proxy") {
        probe_net_once(&redacted);
    }
    format!("{action}: {e}")
}

/// 把文本里出现的 http(s) URL 逐个脱敏（保留 host/path 与白名单参数）。
/// 用于 reqwest 这类会把完整 URL 塞进错误文本的场景。
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("http") {
        let tail = &rest[idx..];
        if !tail.starts_with("https://") && !tail.starts_with("http://") {
            out.push_str(&rest[..idx + 4]);
            rest = &rest[idx + 4..];
            continue;
        }
        out.push_str(&rest[..idx]);
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\''))
            .unwrap_or(tail.len());
        out.push_str(&redact_url(&tail[..end]));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// 记录一次 HTTP 非成功状态；`body` 传响应体前缀（可空），能区分
/// 「维护页 / WAF 拦截 / JSON 业务错误 / 404」。
pub fn http_failure(scope: &str, action: &str, url: &str, status: u16, body: &str) {
    let body = snippet(body, 300);
    if body.is_empty() {
        error(
            scope,
            format!("{action}返回 HTTP {status} url={}", redact_url(url)),
        );
    } else {
        error(
            scope,
            format!(
                "{action}返回 HTTP {status} url={} body={body}",
                redact_url(url)
            ),
        );
    }
}

/// 记录响应体解析失败：带上响应体片段，避免「无法连接」掩盖真实的契约变化。
pub fn parse_failure(
    scope: &str,
    action: &str,
    url: &str,
    err: &dyn std::fmt::Display,
    body: &str,
) {
    error(
        scope,
        format!(
            "{action}解析失败 url={} err={err} body={}",
            redact_url(url),
            snippet(body, 300)
        ),
    );
}

/// 网络失败后补充一次环境探测（每个 host 只做一次）：代理、DNS、TCP 443。
fn probe_net_once(url: &str) {
    let Some(host) = host_of(url) else { return };
    {
        let Ok(mut probed) = NET_PROBED.lock() else {
            return;
        };
        if probed.iter().any(|h| h.eq_ignore_ascii_case(&host)) {
            return;
        }
        probed.push(host.clone());
    }
    let proxy = system_proxy_summary();
    let env_proxy = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]
        .into_iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "-".to_string());
    let addrs = resolve_with_timeout(&host, 2_000);
    match &addrs {
        Ok(list) if !list.is_empty() => {
            info(
                "net-diag",
                format!("host={host} dns={list:?} proxy_env={env_proxy} system_proxy={proxy}"),
            );
            match tcp_probe(&list[0], 2_000) {
                Ok(ms) => info("net-diag", format!("host={host} tcp443=ok ({ms}ms)")),
                Err(e) => warn("net-diag", format!("host={host} tcp443=失败: {e}")),
            }
        }
        Ok(_) => warn(
            "net-diag",
            format!("host={host} dns=空结果 proxy_env={env_proxy} system_proxy={proxy}"),
        ),
        Err(e) => warn(
            "net-diag",
            format!("host={host} dns=失败: {e} proxy_env={env_proxy} system_proxy={proxy}"),
        ),
    }
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = rest.split('/').next()?.split('?').next()?;
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?.trim();
    // 「not a url」这类输入不能被当成 host（否则会拿它去做 DNS 探测）。
    let valid = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '[' | ']'));
    if valid {
        Some(host.to_string())
    } else {
        None
    }
}

fn resolve_with_timeout(host: &str, timeout_ms: u64) -> Result<Vec<std::net::SocketAddr>, String> {
    let host = host.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = std::net::ToSocketAddrs::to_socket_addrs(&(host.as_str(), 443))
            .map(|it| it.collect::<Vec<_>>())
            .map_err(|e| e.to_string());
        let _ = tx.send(out);
    });
    match rx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
        Ok(r) => r,
        Err(_) => Err(format!("DNS 解析超时（>{timeout_ms}ms）")),
    }
}

fn tcp_probe(addr: &std::net::SocketAddr, timeout_ms: u64) -> Result<u128, String> {
    let start = std::time::Instant::now();
    let timeout = std::time::Duration::from_millis(timeout_ms);
    match std::net::TcpStream::connect_timeout(addr, timeout) {
        Ok(_) => Ok(start.elapsed().as_millis()),
        Err(e) => Err(e.to_string()),
    }
}

/// reqwest 错误归类。除了官方谓词，还要看底层 io 错误文本：Windows 上
/// 10060/10054/11001 这类码在 `Display` 里，用户看得到但看不出含义。
fn classify_reqwest(e: &reqwest::Error) -> &'static str {
    let text = error_chain(e).to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if e.is_timeout() || has(&["timed out", "10060"]) {
        "timeout"
    } else if has(&[
        "dns",
        "11001",
        "name or service not known",
        "lookup address",
    ]) {
        "dns"
    } else if has(&["certificate", "tls", "handshake", "ssl"]) {
        "tls"
    } else if has(&["proxy", "tunnel"]) {
        "proxy"
    } else if e.is_connect() || has(&["connection refused", "10061", "10054", "connection reset"]) {
        "connect"
    } else if e.is_redirect() {
        "redirect"
    } else if e.is_decode() {
        "decode"
    } else if e.is_body() {
        "body"
    } else if e.is_request() {
        "request"
    } else {
        "other"
    }
}

/// 把错误的 source 链拼成一行，保留最底层的 io/hyper 原因。
fn error_chain(e: &reqwest::Error) -> String {
    let mut parts = vec![e.to_string()];
    let mut src: Option<&(dyn std::error::Error + 'static)> = std::error::Error::source(e);
    while let Some(s) = src {
        let text = s.to_string();
        if !parts.iter().any(|p| p == &text) {
            parts.push(text);
        }
        src = s.source();
    }
    parts.join(" <- ")
}

/// URL 脱敏：保留 scheme/host/path，只保留诊断需要的白名单 query 参数。
/// 票据（`ticket=`）等一次性凭证不落盘。
pub fn redact_url(raw: &str) -> String {
    let raw = raw.trim();
    let Some((base, query)) = raw.split_once('?') else {
        return raw.to_string();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| {
            let key = kv.split('=').next().unwrap_or("").to_ascii_lowercase();
            matches!(
                key.as_str(),
                "format" | "version" | "limit" | "offset" | "lang" | "language"
            )
        })
        .collect();
    if kept.is_empty() {
        format!("{base}?<已脱敏>")
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

/// 截断并清理响应体片段（去控制字符、压成一行），用于日志。
pub fn snippet(body: &str, cap: usize) -> String {
    let mut out: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(cap)
        .collect();
    let compressed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    out.clear();
    out.push_str(&compressed);
    out
}

/// 读最新 `max_lines` 行（设置页预览/报障复制用；文件很大时从尾部读）。
pub fn tail(max_lines: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path()) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].iter().map(|s| s.to_string()).collect()
}

/// 读取整个日志原文（程序内查看器/一键复制用）。
///
/// 不存在或读失败返回空串；非法 UTF-8 用替换符兜底——崩溃时最后一行可能停在
/// 半个 UTF-8 字符上，不能因此让整个查看器空掉。
pub fn dump() -> String {
    let Ok(bytes) = std::fs::read(path()) else {
        return String::new();
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_ticket_and_keeps_diagnostic_query() {
        assert_eq!(
            redact_url("https://api.example.com/api/download/ticket?ticket=secret&x=1"),
            "https://api.example.com/api/download/ticket?<已脱敏>"
        );
        assert_eq!(
            redact_url(
                "https://api.example.com/api/Language/export/all/zh-Hans?format=tfa&version=3.5.9"
            ),
            "https://api.example.com/api/Language/export/all/zh-Hans?format=tfa&version=3.5.9"
        );
    }

    #[test]
    fn host_is_extracted_without_port_or_userinfo() {
        assert_eq!(
            host_of("https://user:pass@cdn.example.com:8443/a/b?x=1").as_deref(),
            Some("cdn.example.com")
        );
        assert_eq!(
            host_of("http://example.com").as_deref(),
            Some("example.com")
        );
        assert_eq!(host_of("not a url"), None);
    }

    #[test]
    fn snippet_stays_single_line_and_bounded() {
        let s = snippet("a\nb\r\nc", 3);
        assert_eq!(s, "a b");
        let long = snippet(&"x".repeat(500), 100);
        assert_eq!(long.len(), 100);
    }

    #[test]
    fn writes_lines_and_startup_header() {
        let dir = std::env::temp_dir().join(format!("trovepal-diag-unit-{}", std::process::id()));
        let file = dir.join("gpui.log");
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("TROVEPAL_LOG_FILE", &file);
        let before = writes();
        error("unit", "boom");
        assert!(writes() > before);
        // 启动头会读注册表/系统信息，顺带验证该路径不会 panic。
        session_start("9.9.9");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[ERROR] [unit] boom"), "{text}");
        assert!(text.contains("===== 启动 v9.9.9 pid="), "{text}");
        assert!(text.contains("[env] exe="), "{text}");
        // 每行都带本地时间前缀（YYYY-MM-DD HH:MM:SS.mmm）
        for line in text.lines() {
            assert!(
                line.len() > 24 && line.as_bytes()[4] == b'-',
                "缺少时间前缀: {line}"
            );
        }
        std::env::remove_var("TROVEPAL_LOG_FILE");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
