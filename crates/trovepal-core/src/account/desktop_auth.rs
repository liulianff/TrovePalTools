//! GPUI 桌面端浏览器 PKCE 账号授权与 Windows DPAPI 加密会话持久化。
//!
//! 约束：
//! - 桌面端不收密码、不读浏览器 Cookie。
//! - 授权 URL 仅从构建期注入的 HTTPS 白名单（`TROVEPAL_PRIMARY_URL` / `TROVEPAL_FALLBACK_URL`）构造。
//! - 令牌使用 Windows DPAPI（`CryptProtectData`）加密落盘，绝不以明文存储或写入诊断日志。

use std::fs;
use std::sync::Mutex;
use std::path::PathBuf;

use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{appdata, client::Client, endpoints};

const SESSION_FILE_NAME: &str = "desktop-auth.dat";
pub const SESSION_EXPIRED: &str = "桌面登录已失效，请重新登录";

/// 从 URL 中提取规范化小写主机名。
fn configured_host(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw.trim()).ok()?;
    Some(url.host_str()?.to_ascii_lowercase())
}

/// 判断 `host` 是否匹配已配置的来源主机（含去掉 `www.` 的裸域）。
fn matches_origin_host(host: &str, configured: &str) -> bool {
    let Some(target) = configured_host(configured) else {
        return false;
    };
    let apex = target.strip_prefix("www.").unwrap_or(&target);
    host == target || host == apex
}

/// 判断 `host` 是否匹配已配置的来源主机、裸域或 `api.<裸域>`。
fn matches_first_party_avatar_host(host: &str, configured: &str) -> bool {
    let Some(target) = configured_host(configured) else {
        return false;
    };
    let apex = target.strip_prefix("www.").unwrap_or(&target);
    host == target || host == apex || host == format!("api.{apex}")
}

/// 正式版只返回构建期注入的官方 HTTPS 来源（`TROVEPAL_PRIMARY_URL` / `TROVEPAL_FALLBACK_URL`）。
/// 配置里的路径、凭据和自定义主机均不转发。
fn allowed_origin(raw: &str, allow_loopback: bool) -> String {
    let Ok(url) = reqwest::Url::parse(raw.trim()) else {
        return endpoints::PRIMARY.to_string();
    };
    if !url.username().is_empty() || url.password().is_some() {
        return endpoints::PRIMARY.to_string();
    }
    if allow_loopback
        && matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
    {
        return url.origin().ascii_serialization();
    }
    if let Some(host) = url.host_str().map(|h| h.to_ascii_lowercase()) {
        if !endpoints::FALLBACK.is_empty() && matches_origin_host(&host, endpoints::FALLBACK) {
            return endpoints::FALLBACK.to_string();
        }
    }
    endpoints::PRIMARY.to_string()
}

pub(crate) fn desktop_origin(raw: &str) -> String {
    allowed_origin(raw, cfg!(debug_assertions))
}

pub fn effective_backend_url(configured: &str) -> String {
    #[cfg(debug_assertions)]
    if let Ok(raw) = std::env::var("TROVEPAL_BACKEND_URL") {
        if !raw.trim().is_empty() {
            return desktop_origin(&raw);
        }
    }
    desktop_origin(configured)
}

/// 正在进行中的 PKCE 浏览器登录流程。
#[derive(Debug, Clone)]
pub struct PkceLoginFlow {
    code_verifier: String,
    code_challenge: String,
    state: String,
    authorize_url: String,
}

impl PkceLoginFlow {
    pub fn start(configured_backend_url: &str, device_name: &str) -> Self {
        let code_verifier = random_base64url(32); // 43 chars
        let code_challenge = compute_pkce_s256(&code_verifier);
        let state = random_base64url(24);
        let origin = desktop_origin(configured_backend_url);
        let safe_device = url_encode(device_name.trim());
        let authorize_url = format!(
            "{origin}/auth/desktop-authorize?challenge={code_challenge}&state={state}&device={safe_device}"
        );

        Self {
            code_verifier,
            code_challenge,
            state,
            authorize_url,
        }
    }

    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    pub fn state(&self) -> &str {
        &self.state
    }

    pub fn code_challenge(&self) -> &str {
        &self.code_challenge
    }

    pub fn code_verifier(&self) -> &str {
        &self.code_verifier
    }
}

/// 已登录的桌面受限会话（含短期 AccessToken 与可撤销 RefreshToken）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopAuthSession {
    pub access_token: String,
    pub refresh_token: String,
    pub access_token_expires_at: String,
    pub refresh_token_expires_at: String,
    pub session_id: i64,
    pub user_id: i32,
    pub username: String,
    #[serde(default)]
    pub avatar: Option<String>,
    pub scope: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub email_confirmed: bool,
    #[serde(default)]
    pub feedback_email_notify: bool,
}

impl DesktopAuthSession {
    /// AccessToken 是否已过期或 90 秒内即将过期。
    pub fn needs_refresh(&self) -> bool {
        let Ok(exp) = DateTime::parse_from_rfc3339(&self.access_token_expires_at) else {
            return true;
        };
        exp.with_timezone(&Utc) <= Utc::now() + Duration::seconds(90)
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenResponseWire {
    access_token: String,
    refresh_token: String,
    access_token_expires_at: String,
    refresh_token_expires_at: String,
    session_id: i64,
    user: UserWire,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UserWire {
    id: i32,
    username: String,
    #[serde(default)]
    avatar: Option<String>,
    scope: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    email_confirmed: bool,
    #[serde(default)]
    feedback_email_notify: bool,
}

impl From<TokenResponseWire> for DesktopAuthSession {
    fn from(w: TokenResponseWire) -> Self {
        Self {
            access_token: w.access_token,
            refresh_token: w.refresh_token,
            access_token_expires_at: w.access_token_expires_at,
            refresh_token_expires_at: w.refresh_token_expires_at,
            session_id: w.session_id,
            user_id: w.user.id,
            username: w.user.username,
            avatar: w.user.avatar,
            scope: w.user.scope,
            email: w.user.email,
            email_confirmed: w.user.email_confirmed,
            feedback_email_notify: w.user.feedback_email_notify,
        }
    }
}

/// 用一次性授权码 + PKCE code_verifier 换取桌面受限会话并加密持久化。
pub fn exchange_code(
    backend_url: &str,
    code: &str,
    code_verifier: &str,
    device_name: &str,
) -> Result<DesktopAuthSession, String> {
    let session = exchange_pending_code(backend_url, code, code_verifier, device_name)?;
    save_session(&session)?;
    Ok(session)
}

/// 只交换凭据。支持取消的调用方确认登录流程仍有效后才能持久化。
pub fn exchange_pending_code(
    backend_url: &str,
    code: &str,
    code_verifier: &str,
    device_name: &str,
) -> Result<DesktopAuthSession, String> {
    let client = Client::for_desktop(backend_url)?;
    let payload = serde_json::json!({
        "code": code.trim(),
        "codeVerifier": code_verifier.trim(),
        "deviceName": device_name.trim(),
    });
    let (status, bytes) = client.signed_post_json("/api/auth/desktop/exchange", &payload)?;
    if status != 200 {
        return Err(parse_error_message(&bytes, status));
    }
    let wire: TokenResponseWire =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析登录响应失败: {e}"))?;
    Ok(wire.into())
}

// 网络续期串行化。文件锁不跨网络调用，退出登录无需等待网络。
static REFRESH_LOCK: Mutex<()> = Mutex::new(());
static FILE_LOCK: Mutex<()> = Mutex::new(());

fn same_session(a: &DesktopAuthSession, b: &DesktopAuthSession) -> bool {
    a.user_id == b.user_id && a.session_id == b.session_id
}

pub(crate) fn refresh_session(
    backend_url: &str,
    current: &DesktopAuthSession,
) -> Result<DesktopAuthSession, String> {
    let _refresh = REFRESH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let saved = load_saved_session()
        .filter(|s| same_session(s, current))
        .ok_or_else(|| SESSION_EXPIRED.to_string())?;
    // 另一个请求可能已经完成轮换，复用它的结果。
    if saved.refresh_token != current.refresh_token && !saved.needs_refresh() {
        return Ok(saved);
    }
    let client = Client::for_desktop(backend_url)?;
    let payload = serde_json::json!({ "refreshToken": saved.refresh_token });
    let (status, bytes) = client.signed_post_json("/api/auth/desktop/refresh", &payload)?;
    if status == 401 {
        return Err(SESSION_EXPIRED.to_string());
    }
    if status != 200 {
        return Err(parse_error_message(&bytes, status));
    }
    let wire: TokenResponseWire =
        serde_json::from_slice(&bytes).map_err(|e| format!("解析续期响应失败: {e}"))?;
    let session: DesktopAuthSession = wire.into();
    if !same_session(&session, current) {
        return Err(SESSION_EXPIRED.to_string());
    }
    {
        let _file = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if read_session().is_some_and(|s| same_session(&s, &saved) && s.refresh_token == saved.refresh_token) {
            write_session(&session)?;
            return Ok(session);
        }
    }
    // 续期期间已退出或切换账号，不再写入本地。
    logout_session(backend_url, Some(&session));
    Err(SESSION_EXPIRED.to_string())
}

/// 本地凭据由界面切换账号时同步移除。迟到的远程注销不得删除新会话。
pub fn logout_session(backend_url: &str, session: Option<&DesktopAuthSession>) {
    if let Some(s) = session {
        let _ = revoke_session(backend_url, s);
    }
}

pub fn revoke_session(backend_url: &str, session: &DesktopAuthSession) -> Result<(), String> {
    let client = Client::for_desktop(backend_url)?;
    let payload = serde_json::json!({ "refreshToken": session.refresh_token });
    let (status, bytes) = client.signed_post_json("/api/auth/desktop/logout", &payload)?;
    if status == 200 {
        Ok(())
    } else {
        Err(parse_error_message(&bytes, status))
    }
}

/// 确保拿到可用的 AccessToken（临期时自动刷新并落盘）。
pub fn ensure_fresh_session(
    backend_url: &str,
    current: &DesktopAuthSession,
) -> Result<DesktopAuthSession, String> {
    if !current.needs_refresh() {
        return Ok(current.clone());
    }
    refresh_session(backend_url, current)
}

/// Restore the avatar for saved sessions, including sessions created before avatar support.
pub fn restore_profile(backend_url: &str, mut session: DesktopAuthSession) -> DesktopAuthSession {
    if session.needs_refresh() {
        return refresh_session(backend_url, &session).unwrap_or(session);
    }
    let profile = Client::for_desktop(backend_url)
        .and_then(|client| {
            client.bearer_json_request(
                "GET",
                "/api/auth/desktop/me",
                &session.access_token,
                None,
                false,
            )
        })
        .ok()
        .filter(|(status, _)| *status == 200)
        .and_then(|(_, body)| serde_json::from_slice::<UserWire>(&body).ok())
        .filter(|user| user.id == session.user_id);
    if let Some(user) = profile.filter(|user| user.avatar != session.avatar) {
        session.avatar = user.avatar;
        let _file = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut saved) = read_session()
            .filter(|s| same_session(s, &session) && s.refresh_token == session.refresh_token)
        {
            saved.avatar.clone_from(&session.avatar);
            let _ = write_session(&saved);
        }
    }
    session
}

fn avatar_url(backend_url: &str, raw: &str) -> Option<reqwest::Url> {
    let origin = reqwest::Url::parse(&desktop_origin(backend_url)).ok()?;
    let url = origin.join(raw.trim()).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.origin() == origin.origin() && url.path().starts_with("/user/avatars/") {
        return Some(url);
    }
    if url.port().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if (matches_first_party_avatar_host(&host, endpoints::PRIMARY)
        || matches_first_party_avatar_host(&host, endpoints::FALLBACK))
        && url.path().starts_with("/user/avatars/")
    {
        return origin.join(url.path()).ok();
    }
    match host.as_str() {
        "avatars.githubusercontent.com"
        | "cdn.discordapp.com"
        | "q.qlogo.cn"
        | "thirdqq.qlogo.cn"
        | "qlogo.cn"
            if url.scheme() == "https" =>
        {
            Some(url)
        }
        _ => None,
    }
}

/// Use a separate client without desktop credentials, even for first-party avatars.
pub fn fetch_avatar(backend_url: &str, raw: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    const MAX_BYTES: u64 = 2 * 1024 * 1024;
    let url = avatar_url(backend_url, raw)?;
    let response = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?
        .get(url)
        .header(reqwest::header::CACHE_CONTROL, "no-cache")
        .send()
        .ok()?;
    if !response.status().is_success() || response.content_length().is_some_and(|n| n > MAX_BYTES) {
        return None;
    }
    let mut bytes = Vec::new();
    response.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_BYTES).then_some(bytes)
}

fn session_file_path() -> Result<PathBuf, String> {
    let dir = appdata::ensure().map_err(|e| format!("无法定位应用数据目录: {e}"))?;
    Ok(dir.join(SESSION_FILE_NAME))
}

/// 读取并解密本地保存的桌面会话；不存在或损坏时返回 None。
pub fn load_saved_session() -> Option<DesktopAuthSession> {
    let _file = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    read_session()
}

fn read_session() -> Option<DesktopAuthSession> {
    let path = session_file_path().ok()?;
    let encrypted = fs::read(&path).ok()?;
    if encrypted.is_empty() {
        return None;
    }
    let plain = dpapi_unprotect(&encrypted).ok()?;
    serde_json::from_slice::<DesktopAuthSession>(&plain).ok()
}

// 偏好请求没有写入令牌的权限。退出、切换账号或刷新轮换后丢弃迟到的响应。
fn merge_profile(
    saved: Option<DesktopAuthSession>,
    profile: &DesktopAuthSession,
) -> Option<DesktopAuthSession> {
    let mut current = saved?;
    if !same_session(&current, profile) || current.refresh_token != profile.refresh_token {
        return None;
    }
    current.email.clone_from(&profile.email);
    current.email_confirmed = profile.email_confirmed;
    current.feedback_email_notify = profile.feedback_email_notify;
    Some(current)
}

pub fn update_saved_profile(profile: &DesktopAuthSession) -> Result<bool, String> {
    let _file = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(updated) = merge_profile(read_session(), profile) else {
        return Ok(false);
    };
    write_session(&updated)?;
    Ok(true)
}

/// 使用 Windows DPAPI 加密持久化桌面会话。
pub fn save_session(session: &DesktopAuthSession) -> Result<(), String> {
    let _file = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    write_session(session)
}

fn write_session(session: &DesktopAuthSession) -> Result<(), String> {
    let path = session_file_path()?;
    let plain = serde_json::to_vec(session).map_err(|e| format!("序列化会话失败: {e}"))?;
    let encrypted = dpapi_protect(&plain)?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, encrypted).map_err(|e| format!("写入会话文件失败: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("保存会话文件失败: {e}"))
}

pub fn take_saved_session() -> Result<Option<DesktopAuthSession>, String> {
    let _file = FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let session = read_session();
    match fs::remove_file(session_file_path()?) {
        Ok(()) => Ok(session),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("清除本地登录信息失败: {e}")),
    }
}

pub fn compute_pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn random_base64url(byte_len: usize) -> String {
    let mut buf = vec![0u8; byte_len];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

pub(crate) fn parse_error_message(bytes: &[u8], status: u16) -> String {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(bytes) {
        if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
            if !m.trim().is_empty() {
                return m.trim().to_string();
            }
        }
    }
    format!("请求失败 (HTTP {status})")
}

#[cfg(windows)]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return Err("Windows DPAPI 加密桌面令牌失败".to_string());
    }

    let result = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(result)
}

#[cfg(windows)]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &input,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 || output.pbData.is_null() {
        return Err("Windows DPAPI 解密桌面令牌失败".to_string());
    }

    let result = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(result)
}

#[cfg(not(windows))]
fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, String> {
    Ok(plain.to_vec())
}

#[cfg(not(windows))]
fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, String> {
    Ok(cipher.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_api_only_uses_official_https_or_debug_loopback() {
        for url in [
            "https://custom.invalid",
            "http://127.0.0.1:5000",
            "https://fallback.example.org.invalid",
            "https://fallback.example.org@other.invalid",
        ] {
            assert_eq!(allowed_origin(url, false), endpoints::PRIMARY);
        }
        if !endpoints::FALLBACK.is_empty() {
            assert_eq!(allowed_origin(endpoints::FALLBACK, false), endpoints::FALLBACK);
        }
        assert_eq!(allowed_origin("http://localhost:5220/path", true), "http://localhost:5220");
        assert_eq!(allowed_origin("http://localhost:5220@other.invalid", true), endpoints::PRIMARY);
    }

    #[test]
    fn pkce_flow_generates_valid_s256_and_official_url() {
        let flow = PkceLoginFlow::start("http://evil.example.com", "My PC");
        assert!(flow
            .authorize_url()
            .starts_with(&format!("{}/auth/desktop-authorize?", endpoints::PRIMARY)));
        assert!(flow.code_verifier().len() >= 43);
        assert_eq!(flow.code_challenge(), compute_pkce_s256(flow.code_verifier()));

        if !endpoints::FALLBACK.is_empty() {
            let fb_flow = PkceLoginFlow::start(endpoints::FALLBACK, "My PC");
            assert!(fb_flow
                .authorize_url()
                .starts_with(&format!("{}/auth/desktop-authorize?", endpoints::FALLBACK)));
        }
    }

    #[test]
    fn avatar_survives_token_exchange_and_session_storage() {
        let response = serde_json::json!({
            "accessToken": "access", "refreshToken": "refresh", "sessionId": 1,
            "accessTokenExpiresAt": "", "refreshTokenExpiresAt": "",
            "user": {"id": 7, "username": "Test", "scope": "feedback", "avatar": "/user/avatars/7/a.png"}
        });
        let session: DesktopAuthSession = serde_json::from_value::<TokenResponseWire>(response)
            .unwrap()
            .into();
        let saved = serde_json::to_vec(&session).unwrap();
        let restored: DesktopAuthSession = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.avatar.as_deref(), Some("/user/avatars/7/a.png"));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn avatar_download_does_not_send_credentials_or_follow_redirects() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for response in [
                "200 OK\r\nContent-Length: 3\r\n\r\npng",
                "302 Found\r\nLocation: /other\r\nContent-Length: 0\r\n\r\n",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 4096];
                let n = socket.read(&mut buf).unwrap();
                let headers = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                assert!(headers.starts_with("get /user/avatars/1/avatar.png "));
                assert!(!headers.contains("authorization:") && !headers.contains("cookie:"));
                write!(socket, "HTTP/1.1 {response}").unwrap();
            }
        });
        let path = "/user/avatars/1/avatar.png";
        assert_eq!(fetch_avatar(&base, path).unwrap(), b"png");
        assert!(fetch_avatar(&base, path).is_none());
        server.join().unwrap();
    }

    #[test]
    fn desktop_avatar_sources_are_restricted() {
        let base = if !endpoints::FALLBACK.is_empty() {
            endpoints::FALLBACK
        } else {
            "http://localhost:5220"
        };
        if !endpoints::PRIMARY.is_empty() {
            let api_avatar = format!(
                "{}/user/avatars/7/avatar.png",
                endpoints::PRIMARY.replace("://www.", "://api.")
            );
            let url = avatar_url(base, &api_avatar).unwrap();
            assert_eq!(
                url.as_str(),
                format!("{base}/user/avatars/7/avatar.png")
            );
        }
        assert!(avatar_url(base, "/user/avatars/7/avatar.png").is_some());
        assert!(avatar_url(base, "https://avatars.githubusercontent.com/u/7?v=4").is_some());
        assert!(avatar_url(base, "https://evil.example/user/avatars/7/avatar.png").is_none());
        assert!(avatar_url(base, "http://cdn.discordapp.com/a.png").is_none());
        assert!(avatar_url(base, "/api/auth/desktop/me").is_none());
    }

    #[test]
    fn profile_updates_cannot_restore_or_replace_credentials() {
        let mut saved = DesktopAuthSession {
            access_token: "latest".into(),
            refresh_token: "current".into(),
            access_token_expires_at: String::new(),
            refresh_token_expires_at: String::new(),
            session_id: 7,
            user_id: 1,
            username: "Owner".into(),
            avatar: None,
            scope: "feedback".into(),
            email: None,
            email_confirmed: false,
            feedback_email_notify: false,
        };
        let mut legacy = serde_json::to_value(&saved).unwrap();
        legacy.as_object_mut().unwrap().remove("avatar");
        assert!(serde_json::from_value::<DesktopAuthSession>(legacy).unwrap().avatar.is_none());
        let mut profile = saved.clone();
        profile.access_token = "stale".into();
        profile.feedback_email_notify = true;
        let updated = merge_profile(Some(saved.clone()), &profile).unwrap();
        assert_eq!(updated.access_token, "latest");
        assert!(updated.feedback_email_notify);
        assert!(merge_profile(None, &profile).is_none());
        saved.refresh_token = "rotated".into();
        assert!(merge_profile(Some(saved.clone()), &profile).is_none());
        saved.refresh_token.clone_from(&profile.refresh_token);
        saved.session_id += 1;
        assert!(merge_profile(Some(saved.clone()), &profile).is_none());
        saved.session_id = profile.session_id;
        saved.user_id += 1;
        assert!(merge_profile(Some(saved), &profile).is_none());
    }

    #[test]
    fn dpapi_roundtrip_encrypts_and_decrypts() {
        let secret = b"{\"access_token\":\"abc\",\"refresh_token\":\"xyz\"}";
        let cipher = dpapi_protect(secret).expect("protect");
        #[cfg(windows)]
        assert_ne!(cipher.as_slice(), secret);
        let plain = dpapi_unprotect(&cipher).expect("unprotect");
        assert_eq!(plain.as_slice(), secret);
    }
}
