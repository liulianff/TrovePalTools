//! 桌面端问题反馈辅助模块：官方站点白名单 URL 构造、摘要采集、日志脱敏与离线导出。
//!
//! 设计约束：
//! - 桌面端不读取浏览器 Cookie、不接收网站密码、不保存账号会话。
//! - 外部反馈 URL 仅从官方 HTTPS 白名单构造，不包含日志、路径、联系方式或凭据。
//! - 日志默认关闭；开启时按需从 `diag::path()` 末尾读取最多 200 KiB，可补充上一份轮转日志，
//!   总量严格不超过 512 KiB（UTF-8 字节数），跳过开头残缺行并完整脱敏。
//! - 预览与导出复用同一份 `DiagnosticSnapshot`。

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{config, diag, endpoints, service};

/// 单个当前日志文件末尾读取上限（200 KiB）。
pub const CURRENT_LOG_TAIL_LIMIT: usize = 200 * 1024;
/// 诊断报告总大小上限（512 KiB，与后端文本附件限制对齐）。
pub const MAX_REPORT_BYTES: usize = 512 * 1024;

/// 官方反馈站点白名单（仅允许 HTTPS）。
const OFFICIAL_FEEDBACK_ORIGINS: [&str; 2] = [endpoints::PRIMARY, endpoints::FALLBACK];

/// 脱敏后的环境摘要（不含代理地址、凭据、完整路径或设备唯一标识）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSummary {
    app_version: String,
    os_info: String,
    locale: String,
    route_line: String,
    proxy_enabled: bool,
    game_dir_found: bool,
    enabled_mod_count: usize,
}

impl DiagnosticSummary {
    pub fn collect(cfg: &config::Config, game_dir_found: bool, enabled_mod_count: usize) -> Self {
        let route_line = classify_route_line(&cfg.backend_url);
        let proxy_enabled = diag::system_proxy_snapshot()
            .and_then(|p| p.pac_url().map(|s| !s.trim().is_empty()))
            .unwrap_or(false)
            || std::env::var_os("HTTP_PROXY").is_some()
            || std::env::var_os("HTTPS_PROXY").is_some();
        let os_info = format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH);
        let locale = if cfg.ui_lang.trim().is_empty() {
            "zh-Hans".to_string()
        } else {
            cfg.ui_lang.trim().to_string()
        };

        Self {
            app_version: service::APP_VERSION.to_string(),
            os_info,
            locale,
            route_line,
            proxy_enabled,
            game_dir_found,
            enabled_mod_count,
        }
    }

    pub fn app_version(&self) -> &str {
        &self.app_version
    }
    pub fn os_info(&self) -> &str {
        &self.os_info
    }
    pub fn locale(&self) -> &str {
        &self.locale
    }
    pub fn route_line(&self) -> &str {
        &self.route_line
    }
    pub fn proxy_enabled(&self) -> bool {
        self.proxy_enabled
    }
    pub fn game_dir_found(&self) -> bool {
        self.game_dir_found
    }
    pub fn enabled_mod_count(&self) -> usize {
        self.enabled_mod_count
    }
}

/// 预览与导出共用的脱敏诊断快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSnapshot {
    include_logs: bool,
    text: String,
    byte_len: usize,
    log_note: Option<String>,
}

impl DiagnosticSnapshot {
    pub fn include_logs(&self) -> bool {
        self.include_logs
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn byte_len(&self) -> usize {
        self.byte_len
    }

    pub fn log_note(&self) -> Option<&str> {
        self.log_note.as_deref()
    }
}

/// 仅从官方 HTTPS 白名单构造提交反馈网址（`/feedback?source=gpui`）。
/// 构建期未注入官方域名且非本地调试地址时返回空串。
pub fn feedback_submit_url(configured_api_base: &str) -> String {
    let origin = pick_official_origin(configured_api_base);
    if origin.is_empty() {
        String::new()
    } else {
        format!("{origin}/feedback?source=gpui")
    }
}

/// 仅从官方 HTTPS 白名单构造「我的反馈」网址（`/feedback?tab=mine`）。
/// 构建期未注入官方域名且非本地调试地址时返回空串。
pub fn feedback_history_url(configured_api_base: &str) -> String {
    let origin = pick_official_origin(configured_api_base);
    if origin.is_empty() {
        String::new()
    } else {
        format!("{origin}/feedback?tab=mine")
    }
}

fn pick_official_origin(configured_api_base: &str) -> String {
    let norm = endpoints::normalize(configured_api_base);
    let lower = norm.to_ascii_lowercase();
    #[cfg(debug_assertions)]
    if lower.starts_with("http://localhost:")
        || lower.starts_with("http://127.0.0.1:")
        || lower == "http://localhost"
        || lower == "http://127.0.0.1"
    {
        return norm;
    }
    let fallback = endpoints::normalize(OFFICIAL_FEEDBACK_ORIGINS[1]).to_ascii_lowercase();
    if !fallback.is_empty() && lower == fallback {
        OFFICIAL_FEEDBACK_ORIGINS[1].to_string()
    } else {
        OFFICIAL_FEEDBACK_ORIGINS[0].to_string()
    }
}

fn classify_route_line(configured_api_base: &str) -> String {
    let norm = endpoints::normalize(configured_api_base).to_ascii_lowercase();
    let primary = endpoints::normalize(endpoints::PRIMARY).to_ascii_lowercase();
    let fallback = endpoints::normalize(endpoints::FALLBACK).to_ascii_lowercase();
    if norm.is_empty() || (!primary.is_empty() && norm == primary) {
        "primary".to_string()
    } else if !fallback.is_empty() && norm == fallback {
        "fallback".to_string()
    } else {
        "custom".to_string()
    }
}

/// 构建脱敏诊断快照（预览与导出必须复用同一份返回值）。
pub fn build_diagnostic_snapshot(
    summary: &DiagnosticSummary,
    include_logs: bool,
) -> DiagnosticSnapshot {
    build_diagnostic_snapshot_from_path(summary, include_logs, &diag::path())
}

/// 指定日志路径构建快照（便于测试与离线验证）。
pub fn build_diagnostic_snapshot_from_path(
    summary: &DiagnosticSummary,
    include_logs: bool,
    log_path: &Path,
) -> DiagnosticSnapshot {
    let mut header = String::with_capacity(512);
    header.push_str("=== TrovePal Tools Diagnostic Report ===\n");
    header.push_str(&format!("app_version: {}\n", summary.app_version()));
    header.push_str(&format!("os: {}\n", summary.os_info()));
    header.push_str(&format!("locale: {}\n", summary.locale()));
    header.push_str(&format!("route_line: {}\n", summary.route_line()));
    header.push_str(&format!("proxy_enabled: {}\n", summary.proxy_enabled()));
    header.push_str(&format!("game_dir_found: {}\n", summary.game_dir_found()));
    header.push_str(&format!("enabled_mod_count: {}\n", summary.enabled_mod_count()));
    header.push_str(&format!("logs_included: {}\n", include_logs));

    if !include_logs {
        let len = header.len();
        return DiagnosticSnapshot {
            include_logs: false,
            text: header,
            byte_len: len,
            log_note: None,
        };
    }

    let mut note: Option<String> = None;
    let mut body = header;
    body.push_str("\n--- Recent Sanitized Logs ---\n");

    let budget = MAX_REPORT_BYTES.saturating_sub(body.len());
    let current_limit = CURRENT_LOG_TAIL_LIMIT.min(budget);

    let current_lines = match read_tail_complete_lines(log_path, current_limit) {
        Ok(lines) => lines,
        Err(_) => {
            note = Some("当前日志文件不可读，已仅保留基础摘要".to_string());
            body.push_str("[log unavailable]\n");
            let truncated = clamp_utf8_bytes(&body, MAX_REPORT_BYTES);
            let len = truncated.len();
            return DiagnosticSnapshot {
                include_logs: true,
                text: truncated,
                byte_len: len,
                log_note: note,
            };
        }
    };

    let sanitized_current = sanitize_lines(&current_lines);
    let mut log_section = String::new();

    // 若当前日志未用满预算且存在上一份轮转日志（.1），补充上一份末尾
    let remaining_for_prev = budget.saturating_sub(sanitized_current.len() + 64);
    if remaining_for_prev > 1024 {
        let prev_path = rotated_log_path(log_path);
        if prev_path.exists() {
            if let Ok(prev_lines) = read_tail_complete_lines(&prev_path, remaining_for_prev) {
                let sanitized_prev = sanitize_lines(&prev_lines);
                if !sanitized_prev.is_empty() {
                    log_section.push_str("[rotated log]\n");
                    log_section.push_str(&sanitized_prev);
                    if !log_section.ends_with('\n') {
                        log_section.push('\n');
                    }
                }
            }
        }
    }

    if !sanitized_current.is_empty() {
        log_section.push_str("[current log]\n");
        log_section.push_str(&sanitized_current);
    } else if log_section.is_empty() {
        log_section.push_str("[log empty]\n");
    }

    body.push_str(&log_section);
    let final_text = clamp_utf8_bytes(&body, MAX_REPORT_BYTES);
    let byte_len = final_text.len();

    DiagnosticSnapshot {
        include_logs: true,
        text: final_text,
        byte_len,
        log_note: note,
    }
}

/// 将预览过的同一份脱敏快照导出到本地文件（离线可用）。
pub fn export_snapshot_to_default_dir(snapshot: &DiagnosticSnapshot) -> Result<PathBuf, String> {
    let base_dir = crate::appdata::ensure().map_err(|e| format!("无法定位应用数据目录: {e}"))?;
    let diag_dir = base_dir.join("diagnostics");
    fs::create_dir_all(&diag_dir).map_err(|e| format!("无法创建诊断导出目录: {e}"))?;

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let file_path = diag_dir.join(format!("trovepal-diagnostic-{ts}.txt"));
    export_snapshot_to_path(snapshot, &file_path)?;
    Ok(file_path)
}

pub fn export_snapshot_to_path(snapshot: &DiagnosticSnapshot, path: &Path) -> Result<(), String> {
    if snapshot.text.len() > MAX_REPORT_BYTES {
        return Err("诊断报告超出 512 KiB 上限".to_string());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建导出目录: {e}"))?;
    }
    fs::write(path, snapshot.text.as_bytes()).map_err(|e| format!("写入诊断报告失败: {e}"))
}

fn rotated_log_path(log_path: &Path) -> PathBuf {
    let mut os = log_path.as_os_str().to_os_string();
    os.push(".1");
    PathBuf::from(os)
}

/// 从文件末尾读取最多 `max_bytes` 字节，跳过开头残缺行与非 UTF-8 头部，按完整行返回。
pub fn read_tail_complete_lines(path: &Path, max_bytes: usize) -> std::io::Result<Vec<String>> {
    if max_bytes == 0 {
        return Ok(Vec::new());
    }
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let to_read = (file_len as usize).min(max_bytes);
    let skipped_prefix = file_len > to_read as u64;

    if skipped_prefix {
        file.seek(SeekFrom::End(-(to_read as i64)))?;
    }

    let mut buf = vec![0u8; to_read];
    file.read_exact(&mut buf)?;

    let text = String::from_utf8_lossy(&buf);
    let slice = if skipped_prefix {
        match text.find('\n') {
            Some(idx) => &text[idx + 1..],
            None => "",
        }
    } else {
        text.as_ref()
    };

    Ok(slice.lines().map(|l| l.to_string()).collect())
}

fn sanitize_lines(lines: &[String]) -> String {
    let mut out = String::new();
    for line in lines {
        if is_proxy_env_line(line) {
            out.push_str("[REDACTED_PROXY_ENV]\n");
            continue;
        }
        out.push_str(&sanitize_line(line));
        out.push('\n');
    }
    out
}

fn is_proxy_env_line(line: &str) -> bool {
    let upper = line.to_ascii_uppercase();
    upper.contains("HTTP_PROXY=")
        || upper.contains("HTTPS_PROXY=")
        || upper.contains("ALL_PROXY=")
        || upper.contains("NO_PROXY=")
}

/// 单行日志脱敏：个人路径、代理/PAC 地址、凭据/令牌/Cookie/签名头、URL 查询参数与敏感响应片段。
pub fn sanitize_line(raw: &str) -> String {
    let mut s = raw.to_string();

    // 1. 脱敏个人用户目录路径（Windows / macOS / Linux）
    s = redact_user_paths(&s);

    // 2. 脱敏 URL 查询参数（保留路径，剥离 ?...）
    s = redact_url_queries(&s);

    // 3. 脱敏 PAC / 代理 URL
    s = redact_key_value_ci(&s, "pac=");
    s = redact_key_value_ci(&s, "proxy=");
    s = redact_key_value_ci(&s, "proxy_url=");

    // 4. 脱敏认证头与凭据键值（先匹配 bearer/basic，再匹配 authorization 等头，避免两段式 token 漏网）
    for marker in [
        "bearer ",
        "basic ",
        "authorization:",
        "cookie:",
        "set-cookie:",
        "x-signature:",
        "x-challenge-sig:",
        "x-challenge-id:",
        "x-session-id:",
        "x-api-key:",
        "token=",
        "access_token=",
        "refresh_token=",
        "password=",
        "secret=",
    ] {
        s = redact_after_marker_ci(&s, marker);
    }

    // 5. 脱敏 JSON 敏感字段（"token":"...", "password":"...", "cookie":"..."）
    for json_key in ["\"token\"", "\"access_token\"", "\"refresh_token\"", "\"password\"", "\"secret\"", "\"cookie\""] {
        s = redact_json_field_ci(&s, json_key);
    }

    s
}

fn redact_user_paths(input: &str) -> String {
    let mut result = input.to_string();
    for prefix in ["C:\\Users\\", "c:\\users\\", "/Users/", "/home/"] {
        let mut search_from = 0;
        while let Some(pos) = result[search_from..].find(prefix) {
            let abs = search_from + pos;
            let user_start = abs + prefix.len();
            let rest = &result[user_start..];
            let sep_len = rest
                .find(|c: char| c == '\\' || c == '/' || c.is_whitespace() || c == '"' || c == '\'')
                .unwrap_or(rest.len());
            if sep_len > 0 && &rest[..sep_len] != "[REDACTED]" {
                result.replace_range(user_start..user_start + sep_len, "[REDACTED]");
                search_from = user_start + "[REDACTED]".len();
            } else {
                search_from = user_start;
            }
        }
    }
    result
}

fn redact_url_queries(input: &str) -> String {
    let mut result = input.to_string();
    for scheme in ["https://", "http://"] {
        let mut idx = 0;
        while let Some(pos) = result[idx..].find(scheme) {
            let start = idx + pos;
            let rest = &result[start..];
            let url_end = rest
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ')' || c == ']' || c == ',')
                .unwrap_or(rest.len());
            let url_slice = &rest[..url_end];
            if let Some(q_pos) = url_slice.find('?') {
                let q_abs = start + q_pos;
                let end_abs = start + url_end;
                result.replace_range(q_abs..end_abs, "?[redacted]");
                idx = q_abs + "?[redacted]".len();
            } else {
                idx = start + url_end;
            }
        }
    }
    result
}

fn redact_key_value_ci(input: &str, key: &str) -> String {
    redact_after_marker_ci(input, key)
}

fn redact_after_marker_ci(input: &str, marker_lower: &str) -> String {
    let mut result = input.to_string();
    let mut search_from = 0;
    loop {
        let lower = result.to_ascii_lowercase();
        let Some(pos) = lower[search_from..].find(marker_lower) else {
            break;
        };
        let abs = search_from + pos;
        let val_start = abs + marker_lower.len();
        let rest = &result[val_start..];
        let trimmed_ws = rest.len() - rest.trim_start_matches(' ').len();
        let content_start = val_start + trimmed_ws;
        let content_rest = &result[content_start..];
        let val_end = content_rest
            .find(|c: char| c.is_whitespace() || c == ';' || c == ',' || c == '"' || c == '\'')
            .unwrap_or(content_rest.len());
        if val_end > 0 && &content_rest[..val_end] != "[REDACTED]" {
            result.replace_range(content_start..content_start + val_end, "[REDACTED]");
            search_from = content_start + "[REDACTED]".len();
        } else {
            search_from = content_start + val_end.max(1);
            if search_from >= result.len() {
                break;
            }
        }
    }
    result
}

fn redact_json_field_ci(input: &str, key_lower: &str) -> String {
    let mut result = input.to_string();
    let mut search_from = 0;
    loop {
        let lower = result.to_ascii_lowercase();
        let Some(pos) = lower[search_from..].find(key_lower) else {
            break;
        };
        let after_key = search_from + pos + key_lower.len();
        let rest = &result[after_key..];
        if let Some(colon_pos) = rest.find(':') {
            let after_colon = after_key + colon_pos + 1;
            let val_rest = result[after_colon..].trim_start();
            let ws_offset = result[after_colon..].len() - val_rest.len();
            let val_start = after_colon + ws_offset;
            if let Some(after_quote) = val_rest.strip_prefix('"') {
                if let Some(close_quote) = after_quote.find('"') {
                    let inner_start = val_start + 1;
                    let inner_end = inner_start + close_quote;
                    if &result[inner_start..inner_end] != "[REDACTED]" {
                        result.replace_range(inner_start..inner_end, "[REDACTED]");
                    }
                    search_from = inner_start + "[REDACTED]".len() + 1;
                    continue;
                }
            }
        }
        search_from = after_key;
        if search_from >= result.len() {
            break;
        }
    }
    result
}

/// 按完整 UTF-8 字符边界截断至不超过 `max_bytes` 字节。
fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary() -> DiagnosticSummary {
        DiagnosticSummary {
            app_version: service::APP_VERSION.to_string(),
            os_info: "windows (x86_64)".to_string(),
            locale: "zh-Hans".to_string(),
            route_line: "official-com".to_string(),
            proxy_enabled: true,
            game_dir_found: true,
            enabled_mod_count: 5,
        }
    }

    #[test]
    fn official_urls_use_whitelist_only() {
        if endpoints::PRIMARY.is_empty() && endpoints::FALLBACK.is_empty() {
            assert_eq!(feedback_submit_url("http://evil.example.com/phish"), "");
            assert_eq!(feedback_history_url("http://evil.example.com/phish"), "");
            return;
        }
        assert_eq!(
            feedback_submit_url(endpoints::PRIMARY),
            format!("{}/feedback?source=gpui", endpoints::PRIMARY)
        );
        assert_eq!(
            feedback_submit_url(endpoints::FALLBACK),
            format!("{}/feedback?source=gpui", endpoints::FALLBACK)
        );
        // 自定义非官方域名回落到官方主站，防止跳去不可信站点
        assert_eq!(
            feedback_submit_url("http://evil.example.com/phish"),
            format!("{}/feedback?source=gpui", endpoints::PRIMARY)
        );
        assert_eq!(
            feedback_history_url(endpoints::FALLBACK),
            format!("{}/feedback?tab=mine", endpoints::FALLBACK)
        );
    }

    #[test]
    fn sanitizes_paths_tokens_headers_and_queries() {
        let line = r#"WARN req failed C:\Users\Alice\AppData\Local\TrovePalTools url=https://www.trovepal.com/api/test?code=secret123&a=1 Authorization: Bearer eyJhbGciOiJIUzI1NiJ9 Cookie: jwt=abc123 X-Signature: deadbeef {"token":"my_secret"}"#;
        let cleaned = sanitize_line(line);
        assert!(!cleaned.contains("Alice"));
        assert!(!cleaned.contains("secret123"));
        assert!(!cleaned.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!cleaned.contains("jwt=abc123"));
        assert!(!cleaned.contains("deadbeef"));
        assert!(!cleaned.contains("my_secret"));
        assert!(cleaned.contains("?[redacted]"));
        assert!(cleaned.contains("[REDACTED]"));
    }

    #[test]
    fn tail_reader_skips_partial_first_line_and_enforces_512k_limit() {
        let dir = std::env::temp_dir().join(format!("trovepal-fb-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let log = dir.join("gpui.log");

        // 构造超过 600 KiB 的日志
        let mut content = String::new();
        for i in 0..8000 {
            content.push_str(&format!(
                "2026-12-14 00:00:00.000 INFO line={i:05} path=C:\\Users\\Bob\\file.txt token=tok_{i}\n"
            ));
        }
        fs::write(&log, &content).unwrap();

        let snap = build_diagnostic_snapshot_from_path(&sample_summary(), true, &log);
        assert!(snap.byte_len() <= MAX_REPORT_BYTES);
        assert!(snap.text().len() <= MAX_REPORT_BYTES);
        assert!(!snap.text().contains("Bob"));
        assert!(!snap.text().contains("tok_7999"));

        // 预览与导出完全一致
        let out = dir.join("exported.txt");
        export_snapshot_to_path(&snap, &out).unwrap();
        let exported = fs::read_to_string(&out).unwrap();
        assert_eq!(exported, snap.text());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logs_disabled_by_default_produces_summary_only() {
        let snap = build_diagnostic_snapshot_from_path(&sample_summary(), false, Path::new("nonexistent.log"));
        assert!(!snap.include_logs());
        assert!(snap.text().contains("app_version:"));
        assert!(!snap.text().contains("Recent Sanitized Logs"));
    }
}
