//! GPUI 桌面端原生反馈 API 客户端（基于受限桌面 Bearer 令牌 + 一次性写操作挑战）。
//!
//! 每次调用前自动检查 AccessToken 有效期并在遇 401 时自动刷新一次；
//! 返回更新后的 `DesktopAuthSession` 以便调用方同步最新内存会话。

use std::fs;
use std::path::{Path, PathBuf};

use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::client::Client;
use crate::desktop_auth::{self, DesktopAuthSession};
use crate::feedback::DiagnosticSnapshot;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFeedbackResult {
    pub id: i64,
    pub status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackAttachmentMeta {
    pub id: i64,
    pub kind: String,
    pub file_name: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackListItem {
    pub id: i64,
    pub source: String,
    pub category: String,
    pub title: String,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_public_reply_at: Option<String>,
    pub public_reply_count: i32,
    pub attachment_count: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackPagedList {
    pub items: Vec<FeedbackListItem>,
    pub total: i32,
    pub page: i32,
    pub page_size: i32,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackReplyItem {
    pub id: i64,
    pub author_type: String,
    pub author_name: String,
    #[serde(default)]
    pub author_avatar: Option<String>,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackStatusAuditItem {
    pub id: i64,
    pub operator_name: String,
    pub old_status: String,
    pub new_status: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackDetail {
    pub id: i64,
    pub source: String,
    pub category: String,
    pub title: String,
    pub content: String,
    pub status: String,
    pub contact: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub last_public_reply_at: Option<String>,
    pub version: i64,
    pub attachments: Vec<FeedbackAttachmentMeta>,
    pub replies: Vec<FeedbackReplyItem>,
    #[serde(default)]
    pub status_audits: Vec<FeedbackStatusAuditItem>,
}

/// 将 RFC3339 时间格式化为本地 `YYYY/MM/DD HH:MM`，解析失败时原样截短返回。
pub fn format_feedback_time(iso: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        return dt
            .with_timezone(&chrono::Local)
            .format("%Y/%m/%d %H:%M")
            .to_string();
    }
    iso.replace('T', " ").chars().take(16).collect()
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopClientMeta {
    pub app_version: String,
    pub os: String,
    pub locale: String,
    pub route_line: String,
    pub proxy_enabled: bool,
    pub game_dir_found: bool,
    pub enabled_mod_count: usize,
}

#[derive(Debug, Clone)]
pub struct CreateFeedbackInput {
    pub client_request_id: String,
    pub category: String,
    pub title: String,
    pub content: String,
    pub contact: Option<String>,
    pub client_meta_json: Option<String>,
    pub image_paths: Vec<PathBuf>,
    pub diagnostic_snapshot: Option<DiagnosticSnapshot>,
}

/// 生成标准 UUID v4 字符串（用于幂等 `clientRequestId` / `clientReplyId`）。
pub fn new_uuid_v4() -> String {
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// 原生提交反馈（带 multipart 截图与可选脱敏诊断报告）。
pub fn create_feedback(
    backend_url: &str,
    session: &DesktopAuthSession,
    input: &CreateFeedbackInput,
) -> Result<(CreateFeedbackResult, DesktopAuthSession), String> {
    let mut fields = vec![
        ("clientRequestId".to_string(), input.client_request_id.clone()),
        ("source".to_string(), "gpui".to_string()),
        ("category".to_string(), input.category.clone()),
        ("title".to_string(), input.title.trim().to_string()),
        ("content".to_string(), input.content.trim().to_string()),
    ];
    if let Some(c) = &input.contact {
        let trimmed = c.trim();
        if !trimmed.is_empty() {
            fields.push(("contact".to_string(), trimmed.to_string()));
        }
    }
    if let Some(meta) = &input.client_meta_json {
        if !meta.trim().is_empty() {
            fields.push(("clientMetaJson".to_string(), meta.clone()));
        }
    }

    let mut files: Vec<(String, String, String, Vec<u8>)> = Vec::new();
    for path in input.image_paths.iter().take(3) {
        let (file_name, mime, bytes) = read_image_file(path)?;
        files.push(("images".to_string(), file_name, mime, bytes));
    }
    if let Some(snap) = &input.diagnostic_snapshot {
        files.push((
            "logFile".to_string(),
            "trovepal-diagnostic.txt".to_string(),
            "text/plain".to_string(),
            snap.text().as_bytes().to_vec(),
        ));
    }

    let client = Client::for_desktop(backend_url)?;
    let mut active = desktop_auth::ensure_fresh_session(backend_url, session)?;

    let (mut status, mut bytes) =
        client.bearer_multipart_post("/api/feedback", &active.access_token, &fields, &files)?;
    if status == 401 {
        active = desktop_auth::refresh_session(backend_url, &active)?;
        let retry =
            client.bearer_multipart_post("/api/feedback", &active.access_token, &fields, &files)?;
        status = retry.0;
        bytes = retry.1;
    }

    if status == 401 {
        return Err(desktop_auth::SESSION_EXPIRED.to_string());
    }
    if status != 200 {
        return Err(desktop_auth::parse_error_message(&bytes, status));
    }
    let result: CreateFeedbackResult =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析提交响应失败: {e}"))?;
    Ok((result, active))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailNotifyPreference {
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub email_confirmed: bool,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailNotifySetResponse {
    pub enabled: bool,
}

/// 查询当前账号的反馈邮件通知偏好。
pub fn get_email_notify(
    backend_url: &str,
    session: &DesktopAuthSession,
) -> Result<(EmailNotifyPreference, DesktopAuthSession), String> {
    request_json_with_refresh(
        backend_url,
        session,
        "GET",
        "/api/feedback/email-notify",
        None,
        false,
    )
}

/// 更新当前账号的反馈邮件通知偏好。
pub fn set_email_notify(
    backend_url: &str,
    session: &DesktopAuthSession,
    enabled: bool,
) -> Result<(bool, DesktopAuthSession), String> {
    let payload = serde_json::json!({ "enabled": enabled });
    let (resp, updated): (EmailNotifySetResponse, DesktopAuthSession) =
        request_json_with_refresh(
            backend_url,
            session,
            "PUT",
            "/api/feedback/email-notify",
            Some(&payload),
            true,
        )?;
    let mut updated = updated;
    updated.feedback_email_notify = resp.enabled;
    Ok((resp.enabled, updated))
}

/// 查询本人反馈列表。
pub fn list_mine(
    backend_url: &str,
    session: &DesktopAuthSession,
    status_filter: Option<&str>,
    page: i32,
    page_size: i32,
) -> Result<(FeedbackPagedList, DesktopAuthSession), String> {
    let mut path = format!("/api/feedback/mine?page={page}&pageSize={page_size}");
    if let Some(st) = status_filter {
        if !st.trim().is_empty() {
            path.push_str("&status=");
            path.push_str(st.trim());
        }
    }
    request_json_with_refresh(backend_url, session, "GET", &path, None, false)
}

/// 查询本人单条反馈详情。
pub fn get_detail(
    backend_url: &str,
    session: &DesktopAuthSession,
    id: i64,
) -> Result<(FeedbackDetail, DesktopAuthSession), String> {
    let path = format!("/api/feedback/{id}");
    request_json_with_refresh(backend_url, session, "GET", &path, None, false)
}

/// 发送追评（带一次性挑战）。
pub fn add_reply(
    backend_url: &str,
    session: &DesktopAuthSession,
    feedback_id: i64,
    client_reply_id: &str,
    content: &str,
) -> Result<(FeedbackReplyItem, DesktopAuthSession), String> {
    let path = format!("/api/feedback/{feedback_id}/replies");
    let payload = serde_json::json!({
        "clientReplyId": client_reply_id,
        "content": content.trim(),
    });
    request_json_with_refresh(backend_url, session, "POST", &path, Some(&payload), true)
}

fn request_json_with_refresh<T: for<'de> Deserialize<'de>>(
    backend_url: &str,
    session: &DesktopAuthSession,
    method: &str,
    path: &str,
    payload: Option<&serde_json::Value>,
    require_challenge: bool,
) -> Result<(T, DesktopAuthSession), String> {
    let client = Client::for_desktop(backend_url)?;
    let mut active = desktop_auth::ensure_fresh_session(backend_url, session)?;

    let (mut status, mut bytes) = client.bearer_json_request(
        method,
        path,
        &active.access_token,
        payload,
        require_challenge,
    )?;

    if status == 401 {
        active = desktop_auth::refresh_session(backend_url, &active)?;
        let retry = client.bearer_json_request(
            method,
            path,
            &active.access_token,
            payload,
            require_challenge,
        )?;
        status = retry.0;
        bytes = retry.1;
    }

    if status == 401 {
        return Err(desktop_auth::SESSION_EXPIRED.to_string());
    }
    if status != 200 {
        return Err(desktop_auth::parse_error_message(&bytes, status));
    }

    let parsed: T = serde_json::from_slice(&bytes).map_err(|e| format!("解析响应失败: {e}"))?;
    Ok((parsed, active))
}

fn read_image_file(path: &Path) -> Result<(String, String, Vec<u8>), String> {
    let bytes = fs::read(path).map_err(|e| format!("读取截图失败: {e}"))?;
    if bytes.len() > 5 * 1024 * 1024 {
        return Err("单张截图不能超过 5 MiB".to_string());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        _ => return Err("仅支持 PNG、JPEG 或 WebP 格式的截图".to_string()),
    };
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("screenshot.png")
        .to_string();
    Ok((name, mime.to_string(), bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_uuid_v4_format() {
        let u1 = new_uuid_v4();
        let u2 = new_uuid_v4();
        assert_eq!(u1.len(), 36);
        assert_ne!(u1, u2);
        assert_eq!(u1.as_bytes()[14], b'4');
    }
}
