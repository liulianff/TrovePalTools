//! 应用内自更新：检查 → 下载 → 验签 → 交给辅助进程替换并重启。
//!
//! 与 tauri 版同一套信任链：制品由 minisign 私钥签名，公钥内嵌在应用里
//! （`tauri-app/src-tauri/tauri.conf.json` 的 `pubkey` 解出第二行），服务器
//! 只转发 `.sig` 文件，不持有私钥。
//!
//! 真正的「换文件 + 重启」由 [`crate::update_helper`] 那个临时副本进程完成：
//! Windows 下运行中的 exe 被锁定，只能等父进程退出后再 rename。
//!
//! 制品通道是统一的 `/api/public/app/latest` 清单 + `/api/public/app/binary/download`
//! 下载。清单的 `binary` 子对象里同一制品带两把签名：wails JSON 四字段
//! （digestAlgo/digest/signatureAlgo/signature，Ed25519ph）服务在野的旧 Wails
//! 客户端原地直升；`minisignSignature` 是本应用的 minisign 信任链，本应用只认它。

use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;

use crate::client::DownloadProgress;
use crate::service::APP_VERSION;

/// minisign 公钥（构建期通过环境变量 `TROVEPAL_UPDATE_PUBKEY` 注入；未配置时为空，拒绝自动更新验签）。
const PUBKEY_B64: &str = match option_env!("TROVEPAL_UPDATE_PUBKEY") {
    Some(v) => v,
    None => "",
};

/// GitHub Releases 更新仓库（默认 `liulianff/TrovePalTools`）。
pub const GITHUB_REPO: &str = "liulianff/TrovePalTools";
pub const GITHUB_API_LATEST: &str =
    "https://api.github.com/repos/liulianff/TrovePalTools/releases/latest";
pub const GITHUB_RELEASES_URL: &str =
    "https://github.com/liulianff/TrovePalTools/releases";
pub const GITHUB_REPO_URL: &str = "https://github.com/liulianff/TrovePalTools";

/// 用户选择的更新检查渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateChannel {
    /// 优先检查 GitHub Releases（下载走加速前缀 → 直连），未配置或失败时回落官方/自定义后端服务器。
    Auto,
    /// 仅检查官方/自定义后端服务器（强制 minisign 验签）。
    Server,
    /// 仅检查 GitHub Releases。
    GitHub,
}

impl UpdateChannel {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "server" | "official" => Self::Server,
            "github" | "git" => Self::GitHub,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Server => "server",
            Self::GitHub => "github",
        }
    }
}

/// 实际命中的更新来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateSource {
    Server,
    GitHub,
}

/// 一次检查得到的更新信息。
#[derive(Debug, Clone)]
pub struct AppUpdate {
    pub version: String,
    pub file_name: String,
    pub size: i64,
    pub sha256: String,
    /// 绝对下载地址（已拼接 base）
    pub url: String,
    /// 可选 gzip 预压缩下载地址（新客户端优先使用，失败自动回退 `url`）
    pub compressed_url: String,
    /// 预压缩文件字节数（0 表示无预压缩制品）
    pub compressed_size: i64,
    pub notes: String,
    pub signature: String,
    /// 服务端下发的更新模式（未知值/缺省回落 Optional）
    pub mode: UpdateMode,
    /// 最低可用客户端版本（当前版本低于它时按 Forced 处理；空=无门槛）
    pub min_client_version: String,
    /// 清单里的安装包元信息（reinstall 模式用；version 与 binary 不一致时为空）
    pub setup_version: String,
    pub setup_sha256: String,
    /// 本次更新的实际来源（决定验签策略与 UI 展示）
    pub source: UpdateSource,
}

/// `/api/public/app/latest` 清单里的 binary 子对象（裸主程序制品）。
#[derive(Debug, Clone, serde::Deserialize)]
struct BinaryMeta {
    version: String,
    #[serde(rename = "fileName")]
    file_name: String,
    #[serde(rename = "sizeBytes", default)]
    size: i64,
    #[serde(default)]
    sha256: String,
    #[serde(rename = "downloadUrl", default)]
    download_url: String,
    #[serde(rename = "compressedDownloadUrl", default)]
    compressed_download_url: Option<String>,
    #[serde(rename = "compressedSizeBytes", default)]
    compressed_size: i64,
    #[serde(rename = "releaseTitle", default)]
    release_title: String,
    #[serde(rename = "releaseNotes", default)]
    release_notes: String,
    /// minisign 签名（单行 base64 或 minisign 原文，两种都接受）。
    /// wails 的 `signature` 字段是另一把 Ed25519ph 签名，本应用不消费。
    #[serde(rename = "minisignSignature", default)]
    signature: String,
}

/// 更新模式(服务端逐版本下发 app/latest 的 policy.mode)。
/// 只对懂 policy 的客户端(1.0.3+)生效;未知值一律回落 Optional。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateMode {
    /// 提示可跳过(现状)
    Optional,
    /// 静默下载,就绪后自动安装重启
    Auto,
    /// 弹窗不可关闭,不更新不能用
    Forced,
    /// 下载安装包卸载重装(结构性变更)
    Reinstall,
}

impl UpdateMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Self::Auto,
            "forced" => Self::Forced,
            "reinstall" => Self::Reinstall,
            _ => Self::Optional,
        }
    }
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct UpdatePolicy {
    #[serde(default)]
    mode: String,
    #[serde(default, rename = "minClientVersion")]
    min_client_version: String,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct InstallerMeta {
    #[serde(default)]
    version: String,
    #[serde(default)]
    sha256: String,
}

#[derive(Debug, Default, serde::Deserialize)]
struct LatestResp {
    #[serde(default)]
    binary: Option<BinaryMeta>,
    #[serde(default)]
    installer: Option<InstallerMeta>,
    #[serde(default)]
    policy: Option<UpdatePolicy>,
}

/// 生效模式:policy.mode 解析(未知回落 Optional);
/// minClientVersion 门槛 = 最强表达:当前版本低于门槛时无视 mode 一律按 Forced。
fn effective_mode(policy: &UpdatePolicy, current: &str) -> UpdateMode {
    let mode = UpdateMode::parse(&policy.mode);
    let min = policy.min_client_version.trim();
    if !min.is_empty() && is_newer(min, current) {
        UpdateMode::Forced
    } else {
        mode
    }
}

/// 点分版本比较：`candidate` 是否比 `current` 新。
pub fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.trim_start_matches('v')
            .split(['.', '-', '+'])
            .map(|p| p.parse::<u32>().unwrap_or(0))
            .collect()
    };
    let a = parse(candidate);
    let b = parse(current);
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        if x != y {
            return x > y;
        }
    }
    false
}

fn http() -> Result<&'static reqwest::blocking::Client, String> {
    crate::network::http::api()
}

/// 更新包下载专用客户端：25–80 MB 在慢线路上可能超过 30 秒，
/// 给足 300 秒（与翻译包下载的 330s 对齐）；连不上/网关错误仍由线路回退兜底。
fn http_download() -> Result<&'static reqwest::blocking::Client, String> {
    crate::network::http::download()
}

/// GitHub 下载加速镜像前缀（构建期可通过 `TROVEPAL_GITHUB_PROXY` 注入自定义前缀）。
const GITHUB_PROXY_ENV: &str = match option_env!("TROVEPAL_GITHUB_PROXY") {
    Some(v) => v,
    None => "",
};

const GITHUB_MIRROR_PREFIXES: &[&str] = &["https://gh-proxy.com/"];

static RUNTIME_GITHUB_PROXY: once_cell::sync::Lazy<Mutex<String>> =
    once_cell::sync::Lazy::new(|| Mutex::new(String::new()));

/// 更新运行时 GitHub Release 加速前缀（由 `Service` 在启动与保存配置时同步）。
pub fn set_runtime_github_proxy(raw: &str) {
    if let Ok(mut g) = RUNTIME_GITHUB_PROXY.lock() {
        *g = raw.trim().to_string();
    }
}

fn is_direct_proxy_token(raw: &str) -> bool {
    matches!(raw.trim().to_ascii_lowercase().as_str(), "direct" | "off" | "none")
}

/// 校验并归一化用户输入的 GitHub 加速前缀。
/// - 留空：使用默认内置镜像
/// - `direct` / `off` / `none`：强制直连 GitHub
/// - `https://...` / `http://...`：自定义加速前缀（需含非空主机名且不含空白）
pub fn validate_github_proxy(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if is_direct_proxy_token(trimmed) {
        return Ok(trimmed.to_ascii_lowercase());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("加速地址不能包含空白字符".to_string());
    }
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .ok_or_else(|| {
            "加速地址需以 https:// 或 http:// 开头，留空恢复默认，或填 direct 直连".to_string()
        })?;
    let host = rest.split('/').next().unwrap_or("");
    if host.is_empty() {
        return Err("加速地址缺少有效主机名".to_string());
    }
    Ok(trimmed.to_string())
}

fn push_mirror_prefix(out: &mut Vec<String>, prefix: &str, raw_url: &str) {
    let p = prefix.trim();
    if !(p.starts_with("https://") || p.starts_with("http://")) {
        return;
    }
    let normalized = if p.ends_with('/') {
        p.to_string()
    } else {
        format!("{p}/")
    };
    let url = format!("{normalized}{raw_url}");
    if !out.contains(&url) {
        out.push(url);
    }
}

/// 为 GitHub Release 下载 URL 生成候选列表（纯函数，便于单测）。
/// `allow_mirrors` 为 true 时按：运行时配置 → 编译期 `TROVEPAL_GITHUB_PROXY` → 内置镜像 → 直连；
/// 当缺乏可信校验（无 sha256 且无有效签名）时必须为 false，仅直连 GitHub。
fn github_download_candidates_with_proxy(
    raw_url: &str,
    allow_mirrors: bool,
    runtime_proxy: &str,
) -> Vec<String> {
    if !allow_mirrors || !raw_url.starts_with("https://github.com/") {
        return vec![raw_url.to_string()];
    }
    let rt = runtime_proxy.trim();
    if is_direct_proxy_token(rt) {
        return vec![raw_url.to_string()];
    }
    let mut out = Vec::with_capacity(GITHUB_MIRROR_PREFIXES.len() + 3);
    if !rt.is_empty() {
        push_mirror_prefix(&mut out, rt, raw_url);
    }
    if !GITHUB_PROXY_ENV.trim().is_empty() {
        push_mirror_prefix(&mut out, GITHUB_PROXY_ENV, raw_url);
    }
    for prefix in GITHUB_MIRROR_PREFIXES {
        push_mirror_prefix(&mut out, prefix, raw_url);
    }
    out.push(raw_url.to_string());
    out
}

fn github_download_candidates(raw_url: &str, allow_mirrors: bool) -> Vec<String> {
    let rt = RUNTIME_GITHUB_PROXY
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    github_download_candidates_with_proxy(raw_url, allow_mirrors, &rt)
}

/// 按渠道检查最新版本。
/// - `Auto`：优先检查 GitHub Releases（下载走国内加速前缀 → 直连），失败时回落官方/自定义后端域名。
/// - `Server`：仅检查官方/自定义后端。
/// - `GitHub`：仅检查 GitHub Releases。
pub fn check_channel(
    base_url: &str,
    channel: UpdateChannel,
    current: &str,
) -> Result<Option<AppUpdate>, String> {
    match channel {
        UpdateChannel::Server => check(base_url, current),
        UpdateChannel::GitHub => check_github(current),
        UpdateChannel::Auto => match check_github(current) {
            Ok(v) => Ok(v),
            Err(gh_err) => {
                if !crate::endpoints::is_configured(base_url) {
                    return Err(gh_err);
                }
                crate::diag::warn(
                    "selfupdate",
                    format!("GitHub 更新渠道失败，回落官方域名: {gh_err}"),
                );
                check(base_url, current)
                    .map_err(|server_err| format!("GitHub: {gh_err}；官方: {server_err}"))
            }
        },
    }
}

#[derive(Debug, serde::Deserialize)]
struct GithubAsset {
    name: String,
    #[serde(default)]
    size: i64,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

#[derive(Debug, serde::Deserialize)]
struct GithubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

fn parse_github_release(rel: GithubRelease, current: &str) -> Result<Option<AppUpdate>, String> {
    let version = rel.tag_name.trim().trim_start_matches('v').to_string();
    if version.is_empty() || !is_newer(&version, current) {
        return Ok(None);
    }
    let exe = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("TrovePalTools.exe"))
        .or_else(|| {
            rel.assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".exe") && !n.contains("setup")
            })
        })
        .ok_or_else(|| "GitHub Release 中未找到可更新的 .exe 文件".to_string())?;
    if exe.browser_download_url.is_empty() {
        return Err("GitHub Release 缺少下载地址".to_string());
    }
    let gz_name = format!("{}.gz", exe.name);
    let (compressed_url, compressed_size) = rel
        .assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(&gz_name) && !a.browser_download_url.is_empty())
        .map(|a| (a.browser_download_url.clone(), a.size))
        .unwrap_or_default();
    let sha256 = exe
        .digest
        .as_deref()
        .and_then(|d| d.trim().strip_prefix("sha256:"))
        .unwrap_or("")
        .to_string();
    let notes = if rel.name.trim().is_empty() {
        rel.body.clone()
    } else if rel.body.trim().is_empty() {
        rel.name.clone()
    } else {
        format!("{}\n{}", rel.name.trim(), rel.body.trim())
    };
    Ok(Some(AppUpdate {
        version,
        file_name: exe.name.clone(),
        size: exe.size,
        sha256,
        url: exe.browser_download_url.clone(),
        compressed_url,
        compressed_size,
        notes,
        signature: String::new(),
        mode: UpdateMode::Optional,
        min_client_version: String::new(),
        setup_version: String::new(),
        setup_sha256: String::new(),
        source: UpdateSource::GitHub,
    }))
}

/// 检查 GitHub Releases 最新版本。
pub fn check_github(current: &str) -> Result<Option<AppUpdate>, String> {
    let client = http()?;
    let resp = client
        .get(GITHUB_API_LATEST)
        .header("User-Agent", format!("TrovePalTools/{APP_VERSION}"))
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| {
            crate::diag::net_failure("selfupdate", "检查 GitHub 更新", GITHUB_API_LATEST, &e);
            format!("检查 GitHub 更新失败: {e}")
        })?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        crate::diag::http_failure("selfupdate", "检查 GitHub 更新", GITHUB_API_LATEST, status, &body);
        return Err(format!("检查 GitHub 更新失败: HTTP {status}"));
    }
    let text = resp
        .text()
        .map_err(|e| format!("读取 GitHub Release 清单失败: {e}"))?;
    let rel: GithubRelease =
        serde_json::from_str(&text).map_err(|e| format!("解析 GitHub Release 清单失败: {e}"))?;
    let sig_assets: Vec<(String, String)> = rel
        .assets
        .iter()
        .filter(|a| !a.browser_download_url.is_empty())
        .map(|a| (a.name.clone(), a.browser_download_url.clone()))
        .collect();
    let mut upd = match parse_github_release(rel, current)? {
        Some(u) => u,
        None => return Ok(None),
    };
    // 若 Release 附带同名 .sig 文件，拉取供 minisign 验签。
    let sig_name = format!("{}.sig", upd.file_name);
    if let Some((_, sig_url)) = sig_assets
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(&sig_name))
    {
        let mut fetched_sig = None;
        let mut last_err = String::new();
        for candidate in github_download_candidates(sig_url, true) {
            match client
                .get(&candidate)
                .header("User-Agent", format!("TrovePalTools/{APP_VERSION}"))
                .send()
            {
                Ok(sig_resp) if sig_resp.status().is_success() => match sig_resp.text() {
                    Ok(sig_text) if !sig_text.trim().is_empty() => {
                        fetched_sig = Some(sig_text);
                        break;
                    }
                    Ok(_) => last_err = "签名文件为空".to_string(),
                    Err(e) => last_err = format!("读取签名文件失败: {e}"),
                },
                Ok(sig_resp) => last_err = format!("HTTP {}", sig_resp.status().as_u16()),
                Err(e) => last_err = format!("{e}"),
            }
        }
        if let Some(sig_text) = fetched_sig {
            upd.signature = sig_text;
        } else if !PUBKEY_B64.trim().is_empty() {
            crate::diag::error(
                "selfupdate",
                format!(
                    "GitHub Release 附带签名文件但拉取失败 version={} file={} error={last_err}",
                    upd.version, upd.file_name
                ),
            );
            return Err(format!("拉取 GitHub 更新签名失败: {last_err}"));
        } else {
            crate::diag::warn(
                "selfupdate",
                format!(
                    "拉取 GitHub 更新签名失败（构建未注入公钥） version={} error={last_err}",
                    upd.version
                ),
            );
        }
    }
    Ok(Some(upd))
}

/// 查最新版本。无制品（204/404，或清单里 binary 缺失/签名未就绪）视为已是最新。
///
/// 官方域名会在 `.com` / `.cn` 之间自动切换：传输层失败或网关 502/503/504 时换线路，
/// 业务错误（403/429/500 等）不换——判定规则见 `crate::endpoints`。
pub fn check(base_url: &str, current: &str) -> Result<Option<AppUpdate>, String> {
    let key = crate::endpoints::normalize(base_url);
    let bases = crate::endpoints::candidates(&key);
    if bases.is_empty() {
        return Err(crate::endpoints::not_configured_err());
    }
    // 首查/过期时测速选路，优先走当前更快的线路
    crate::speedtest::ensure(&key);
    let mut last = String::from("检查更新失败");
    for idx in crate::endpoints::try_order(&key, bases.len()) {
        let base = crate::endpoints::at(&bases, idx);
        match check_one(&base, current) {
            Ok(v) => {
                crate::endpoints::remember(&key, idx);
                return Ok(v);
            }
            Err((false, e)) => return Err(e),
            Err((true, e)) => {
                crate::endpoints::invalidate_speed(&key);
                last = e;
            }
        }
    }
    Err(last)
}

/// 单条线路上的检查；`Err((可换线路?, 文案))`
fn check_one(base: &str, current: &str) -> Result<Option<AppUpdate>, (bool, String)> {
    let url = format!("{base}/api/public/app/latest");
    let resp = http()
        .map_err(|e| (false, e))?
        .get(&url)
        .header("Origin", base)
        .send()
        .map_err(|e| {
            crate::diag::net_failure("selfupdate", "检查更新", &url, &e);
            (true, format!("检查更新失败: {e}"))
        })?;

    if resp.status() == reqwest::StatusCode::NO_CONTENT
        || resp.status() == reqwest::StatusCode::NOT_FOUND
    {
        return Ok(None);
    }
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        crate::diag::http_failure("selfupdate", "检查更新", &url, status, &body);
        return Err((
            matches!(status, 502..=504),
            format!("检查更新失败: HTTP {status}"),
        ));
    }
    let text = resp.text().map_err(|e| {
        crate::diag::net_failure("selfupdate", "读取更新清单", &url, &e);
        (true, format!("解析更新清单失败: {e}"))
    })?;
    let body: LatestResp = serde_json::from_str(&text).map_err(|e| {
        crate::diag::parse_failure("selfupdate", "更新清单", &url, &e, &text);
        (false, format!("解析更新清单失败: {e}"))
    })?;
    let Some(bin) = body.binary else {
        return Ok(None);
    };
    if bin.version.is_empty() || !is_newer(&bin.version, current) {
        return Ok(None);
    }
    if bin.download_url.is_empty() {
        crate::diag::error(
            "selfupdate",
            format!(
                "更新清单缺少下载地址 version={} url={}",
                bin.version,
                crate::diag::redact_url(&url)
            ),
        );
        return Err((false, "更新清单缺少下载地址".to_string()));
    }
    let url = if bin.download_url.starts_with("http") {
        bin.download_url.clone()
    } else {
        format!("{base}{}", bin.download_url)
    };
    let compressed_url = match bin.compressed_download_url.as_deref() {
        Some(raw) if !raw.trim().is_empty() && bin.compressed_size > 0 => {
            if raw.starts_with("http") {
                raw.to_string()
            } else {
                format!("{base}{raw}")
            }
        }
        _ => String::new(),
    };
    let compressed_size = if compressed_url.is_empty() {
        0
    } else {
        bin.compressed_size
    };
    let notes = if bin.release_title.is_empty() {
        bin.release_notes.clone()
    } else {
        format!("{}\n{}", bin.release_title, bin.release_notes)
    };

    // 更新模式:服务端 policy 下发,未知值回落 Optional;
    // minClientVersion 门槛 = 最强表达:当前版本低于门槛时无视 mode 一律按 Forced。
    let policy = body.policy.unwrap_or_default();
    let mode = effective_mode(&policy, current);
    let min_client_version = policy.min_client_version.trim().to_string();

    // reinstall 模式需要清单同时给安装包元信息,且安装包版本与目标版本一致;
    // 不一致时按缺省处理(执行阶段会给出明确错误,回退保留当前安装)
    let (setup_version, setup_sha256) = match body.installer {
        Some(inst) if inst.version == bin.version => (inst.version, inst.sha256),
        _ => (String::new(), String::new()),
    };

    Ok(Some(AppUpdate {
        version: bin.version,
        file_name: bin.file_name,
        size: bin.size,
        sha256: bin.sha256,
        url,
        compressed_url,
        compressed_size,
        notes,
        signature: bin.signature,
        mode,
        min_client_version,
        setup_version,
        setup_sha256,
        source: UpdateSource::Server,
    }))
}

/// `.sig` 有两种可能的形态：minisign 原文，或「把原文再 base64 一次」的单行文本
/// （tauri signer 的产物就是后者，后端原样转发）。两种都接受。
fn sig_text(raw: &str) -> String {
    let t = raw.trim();
    if t.contains("untrusted comment") {
        return t.to_string();
    }
    if let Some(bytes) = crate::util::b64_decode(t) {
        if let Ok(text) = String::from_utf8(bytes) {
            if text.contains("untrusted comment") {
                return text;
            }
        }
    }
    t.to_string()
}

/// 用内置公钥验证 minisign 签名（裸主程序与 NSIS Setup 安装包共用同一信任链）。
pub(crate) fn verify_signature(data: &[u8], signature: &str) -> Result<(), String> {
    if signature.trim().is_empty() {
        return Err("更新制品缺少签名，已拒绝安装".to_string());
    }
    if PUBKEY_B64.trim().is_empty() {
        return Err("未配置更新验签公钥（构建时未设置 TROVEPAL_UPDATE_PUBKEY），已拒绝安装".to_string());
    }
    let pk = minisign_verify::PublicKey::from_base64(PUBKEY_B64.trim())
        .map_err(|e| format!("内置公钥解析失败: {e}"))?;
    let text = sig_text(signature);
    let sig =
        minisign_verify::Signature::decode(&text).map_err(|e| format!("签名格式非法: {e}"))?;
    pk.verify(data, &sig, true)
        .map_err(|_| "更新制品签名校验失败（可能被篡改），已拒绝安装".to_string())
}

/// 解压 gzip 更新包并限制最大输出字节数，防止恶意压缩炸弹耗尽内存。
fn decompress_gzip_bounded(gz_bytes: &[u8], expected_size: i64) -> Result<Vec<u8>, String> {
    let cap = if expected_size > 0 {
        (expected_size as u64).saturating_add(1)
    } else {
        128 * 1024 * 1024
    };
    let decoder = flate2::read::GzDecoder::new(gz_bytes);
    let mut limited = decoder.take(cap);
    let mut out = if expected_size > 0 {
        Vec::with_capacity((expected_size as usize).min(128 * 1024 * 1024))
    } else {
        Vec::new()
    };
    limited
        .read_to_end(&mut out)
        .map_err(|e| format!("解压更新包失败: {e}"))?;
    if expected_size > 0 && out.len() as i64 > expected_size {
        return Err("解压后更新包大小超出预期，已拒绝安装".to_string());
    }
    Ok(out)
}

/// 下载 → 校验 → 落盘 → 拉起辅助进程。成功后调用方应立即退出。
///
/// 优先走 gzip 预压缩通道（体积约为裸 exe 的 1/4），解压后对原始 exe 执行
/// 相同的大小 / SHA-256 / minisign 验签；压缩通道失败自动回退原始下载。
pub fn install(upd: &AppUpdate) -> Result<(), String> {
    let has_sig_verify = !upd.signature.trim().is_empty() && !PUBKEY_B64.trim().is_empty();
    let has_sha256 = !upd.sha256.trim().is_empty();
    let allow_mirrors = has_sig_verify || has_sha256;
    if upd.source == UpdateSource::GitHub && !allow_mirrors {
        crate::diag::warn(
            "selfupdate",
            format!(
                "GitHub 更新缺少 sha256 与有效签名，跳过第三方镜像仅直连 GitHub version={} file={}",
                upd.version, upd.file_name
            ),
        );
    }
    let bytes = if !upd.compressed_url.is_empty() && upd.compressed_size > 0 {
        match fetch_update_package(&upd.compressed_url, allow_mirrors)
            .and_then(|gz| decompress_gzip_bounded(&gz, upd.size))
        {
            Ok(raw) => {
                crate::diag::info(
                    "selfupdate",
                    format!(
                        "已通过 gzip 压缩通道下载更新 compressed={}B raw={}B",
                        upd.compressed_size,
                        raw.len()
                    ),
                );
                raw
            }
            Err(e) => {
                crate::diag::warn(
                    "selfupdate",
                    format!("压缩更新通道失败，回退原始下载: {e}"),
                );
                fetch_update_package(&upd.url, allow_mirrors)?
            }
        }
    } else {
        fetch_update_package(&upd.url, allow_mirrors)?
    };

    if upd.size > 0 && bytes.len() as i64 != upd.size {
        crate::diag::error(
            "selfupdate",
            format!(
                "更新包大小不符 expected={} actual={} url={}",
                upd.size,
                bytes.len(),
                crate::diag::redact_url(&upd.url)
            ),
        );
        return Err(format!(
            "更新包大小不符（期望 {} 字节，实际 {}）",
            upd.size,
            bytes.len()
        ));
    }
    if !upd.sha256.is_empty() {
        let got = crate::util::sha256_hex(&bytes);
        if !got.eq_ignore_ascii_case(&upd.sha256) {
            crate::diag::error(
                "selfupdate",
                format!(
                    "更新包摘要不符 expected={} actual={} url={}",
                    upd.sha256.chars().take(16).collect::<String>(),
                    got.chars().take(16).collect::<String>(),
                    crate::diag::redact_url(&upd.url)
                ),
            );
            return Err("更新包摘要不符，已拒绝安装".to_string());
        }
    }
    match upd.source {
        UpdateSource::Server => {
            verify_signature(&bytes, &upd.signature).map_err(|e| {
                crate::diag::error(
                    "selfupdate",
                    format!(
                        "签名校验失败 version={} file={} error={e}",
                        upd.version, upd.file_name
                    ),
                );
                e
            })?;
        }
        UpdateSource::GitHub => {
            // GitHub Releases 若附带 .sig 且内置了公钥，则强制验签；
            // 否则依赖 HTTPS + Release 摘要（sha256）。
            if !upd.signature.trim().is_empty() && !PUBKEY_B64.trim().is_empty() {
                verify_signature(&bytes, &upd.signature).map_err(|e| {
                    crate::diag::error(
                        "selfupdate",
                        format!(
                            "GitHub 签名校验失败 version={} file={} error={e}",
                            upd.version, upd.file_name
                        ),
                    );
                    e
                })?;
            } else if !upd.signature.trim().is_empty() && PUBKEY_B64.trim().is_empty() {
                crate::diag::warn(
                    "selfupdate",
                    format!(
                        "GitHub Release 附带签名文件但构建未注入 TROVEPAL_UPDATE_PUBKEY version={} file={}",
                        upd.version, upd.file_name
                    ),
                );
            }
        }
    }

    let target = std::env::current_exe().map_err(|e| {
        crate::diag::error(
            "selfupdate",
            format!("取当前程序路径失败 pid={} error={e}", std::process::id()),
        );
        format!("取当前程序路径失败: {e}")
    })?;
    let mut staged = target.clone().into_os_string();
    staged.push(".new");
    let staged = PathBuf::from(staged);
    std::fs::write(&staged, &bytes).map_err(|e| {
        crate::diag::error(
            "selfupdate",
            format!("写入更新包失败 path={} error={e}", staged.display()),
        );
        format!("写入更新包失败: {e}")
    })?;

    let helper = crate::update_helper::stage_self_copy().map_err(|e| {
        crate::diag::error(
            "selfupdate",
            format!(
                "准备更新辅助进程失败 target={} staged={} error={e}",
                target.display(),
                staged.display()
            ),
        );
        e
    })?;
    let mut args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != crate::update_helper::HELPER_FLAG)
        .collect();
    args.retain(|a| {
        !a.starts_with("--parent-pid") && !a.starts_with("--staged") && !a.starts_with("--target")
    });
    let relaunch = crate::util::b64_encode(&serde_json::to_vec(&args).unwrap_or_default());

    Command::new(&helper)
        .arg(crate::update_helper::HELPER_FLAG)
        .arg("--parent-pid")
        .arg(std::process::id().to_string())
        .arg("--staged")
        .arg(&staged)
        .arg("--target")
        .arg(&target)
        .arg("--relaunch")
        .arg(relaunch)
        .spawn()
        .map_err(|e| {
            crate::diag::error(
                "selfupdate",
                format!(
                    "启动更新辅助进程失败 helper={} target={} staged={} error={e}",
                    helper.display(),
                    target.display(),
                    staged.display()
                ),
            );
            format!("启动更新辅助进程失败: {e}")
        })?;
    Ok(())
}

/// 自更新下载进度：UI 每 400ms 轮询一次显示「已下载 / 总大小 MB」。
/// 不在下载时 `done == 0`（安装阶段可据此显示不定态进度条）。
static INSTALL_PROGRESS: Mutex<DownloadProgress> = Mutex::new(DownloadProgress {
    done: 0,
    total: None,
});

/// 读取当前自更新下载进度（线程安全，纯读取）。
pub fn install_progress() -> DownloadProgress {
    INSTALL_PROGRESS.lock().map(|g| *g).unwrap_or_default()
}

fn set_install_progress(pr: DownloadProgress) {
    if let Ok(mut g) = INSTALL_PROGRESS.lock() {
        *g = pr;
    }
}

/// 从绝对 URL 里取"线路根"（scheme + host）
fn configured_of(url: &str) -> String {
    url.split("/api/").next().unwrap_or("").to_string()
}

/// 下载更新包：官方域名按 `.com` / `.cn` 线路改写后依次尝试；
/// GitHub 渠道仅在 `allow_mirrors == true` 时使用加速镜像。
fn fetch_update_package(url: &str, allow_mirrors: bool) -> Result<Vec<u8>, String> {
    // 每次安装尝试都从零开始计进度，避免沿用上一次（失败/重试）的数字
    set_install_progress(DownloadProgress::default());
    let configured = configured_of(url);
    let key = crate::endpoints::normalize(&configured);
    let is_github = url.starts_with("https://github.com/");
    let mut candidates: Vec<(usize, String)> = Vec::new();
    if is_github {
        for (idx, u) in github_download_candidates(url, allow_mirrors)
            .into_iter()
            .enumerate()
        {
            candidates.push((idx, u));
        }
    } else {
        let bases = crate::endpoints::candidates(&key);
        // 大文件下载前确保测速结果是最新的
        crate::speedtest::ensure(&key);
        for idx in crate::endpoints::try_order(&key, bases.len()) {
            let b = crate::endpoints::at(&bases, idx);
            if let Some(t) = crate::endpoints::rehost(url, &b) {
                candidates.push((idx, t));
            }
        }
    }
    if candidates.is_empty() {
        candidates.push((0, url.to_string()));
    }

    let mut last = String::from("下载更新失败");
    for (idx, candidate) in candidates {
        match fetch_update_bytes(&candidate) {
            Ok(b) => {
                if !is_github {
                    crate::endpoints::remember(&key, idx);
                }
                return Ok(b);
            }
            Err((false, e)) => {
                if is_github {
                    last = e;
                    continue;
                }
                return Err(e);
            }
            Err((true, e)) => {
                if !is_github {
                    crate::endpoints::invalidate_speed(&key);
                }
                last = e;
            }
        }
    }
    Err(last)
}

/// 单条线路上的更新包下载；`Err((可换线路?, 文案))`
fn fetch_update_bytes(url: &str) -> Result<Vec<u8>, (bool, String)> {
    let base = configured_of(url);
    let resp = http_download()
        .map_err(|e| (false, e))?
        .get(url)
        .header("Origin", base)
        .send()
        .map_err(|e| {
            crate::diag::net_failure("selfupdate", "下载更新", url, &e);
            (true, format!("下载更新失败: {e}"))
        })?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        crate::diag::http_failure("selfupdate", "下载更新", url, status, &body);
        return Err((
            matches!(status, 502..=504),
            format!("下载更新失败: HTTP {status}"),
        ));
    }

    // 流式读入内存并上报字节进度：更新包通常 20–80 MB，UI 需要「x.x / y.y MB」
    let total = resp.content_length();
    let mut reader = resp;
    let mut out: Vec<u8> = Vec::with_capacity(total.unwrap_or(0).min(128 * 1024 * 1024) as usize);
    let mut buf = [0u8; 64 * 1024];
    let mut done: u64 = 0;
    let mut last_pct: i64 = -1;
    let mut last_emit: u64 = 0;
    set_install_progress(DownloadProgress { done: 0, total });
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                crate::diag::error(
                    "selfupdate",
                    format!(
                        "读取更新流中断 url={} 已收 {} 字节 err={e}",
                        crate::diag::redact_url(url),
                        done
                    ),
                );
                return Err((true, format!("读取更新失败: {e}")));
            }
        };
        out.extend_from_slice(&buf[..n]);
        done += n as u64;
        let pct = total.map(|t| (done.saturating_mul(100) / t) as i64);
        let reached_end = total == Some(done);
        if pct != Some(last_pct) || reached_end || done.saturating_sub(last_emit) >= 1 << 20 {
            if let Some(p) = pct {
                last_pct = p;
            }
            last_emit = done;
            set_install_progress(DownloadProgress { done, total });
        }
    }
    Ok(out)
}

/// 后台线程入口：检查 + 安装。返回安装前的版本号用于提示。
pub fn check_and_install_blocking(base_url: &str) -> Result<Option<String>, String> {
    match check(base_url, APP_VERSION)? {
        Some(upd) => {
            let v = upd.version.clone();
            install(&upd)?;
            Ok(Some(v))
        }
        None => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 更新包下载必须流式上报字节进度（UI 的「x.x / y.y MB」来源）
    #[test]
    fn update_download_reports_byte_progress() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let body = vec![7u8; 3 * 1024 * 1024];
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(&body);
            }
        });

        set_install_progress(DownloadProgress::default());
        let bytes = fetch_update_package(&format!("{base}/api/public/app/binary/download"), false)
            .expect("下载应成功");
        assert_eq!(bytes.len(), 3 * 1024 * 1024);

        let pr = install_progress();
        assert_eq!(pr.done, 3 * 1024 * 1024, "应记录最终已下载字节");
        assert_eq!(pr.total, Some(3 * 1024 * 1024), "应记录 Content-Length");
        assert_eq!(pr.label(), "3.00 MB / 3.00 MB");
        assert!((pr.pct() - 100.0).abs() < 0.01);
    }

    #[test]
    fn version_compare() {
        assert!(is_newer("1.0.3", "1.0.2"));
        assert!(is_newer("1.1.0", "1.0.9"));
        assert!(!is_newer("1.0.2", "1.0.2"));
        assert!(!is_newer("1.0.1", "1.0.2"));
        assert!(is_newer("v2.0", "1.9.9"));
    }

    #[test]
    fn rejects_empty_signature() {
        assert!(verify_signature(b"data", "  ").is_err());
    }

    #[test]
    fn accepts_both_signature_shapes() {
        // minisign 原文原样保留
        let plain = "untrusted comment: signature from minisign secret key\nRWTxxxx\ntrusted comment: hi\nyyyy\n";
        assert_eq!(sig_text(plain), plain.trim());
        // base64 包装一层后仍能还原出原文
        let wrapped = crate::util::b64_encode(plain.as_bytes());
        assert!(sig_text(&wrapped).contains("untrusted comment"));
    }

    /// 后端 app/latest 真实形状：binary 子对象 + 双签名（wails 的 signature 与
    /// 本应用消费的 minisignSignature 并存，两者字段名必须错开互不干扰）。
    #[test]
    fn parses_unified_latest_payload() {
        let body = r#"{
            "version": "1.0.3",
            "releaseLogged": true,
            "installer": { "version": "1.0.3", "fileName": "TrovePalTools-Setup-1.0.3.exe",
                           "sizeBytes": 1, "sha256": "aa", "downloadUrl": "/api/public/app/download" },
            "binary": { "version": "1.0.3", "fileName": "TrovePalTools-windows-amd64-1.0.3.exe",
                        "sizeBytes": 16879616, "sha256": "bb",
                        "downloadUrl": "/api/public/app/binary/download",
                        "releaseTitle": "标题", "releaseNotes": "说明",
                        "digestAlgo": "sha512", "digest": "digest-b64",
                        "signatureAlgo": "ed25519ph", "signature": "wails-sig-b64",
                        "minisignSignature": "minisign-b64" }
        }"#;
        let resp: LatestResp = serde_json::from_str(body).expect("清单应可解析");
        let bin = resp.binary.expect("binary 段应存在");
        assert_eq!(bin.version, "1.0.3");
        assert_eq!(bin.file_name, "TrovePalTools-windows-amd64-1.0.3.exe");
        assert_eq!(bin.size, 16879616);
        assert_eq!(bin.signature, "minisign-b64"); // 只吃 minisign,不碰 wails 的 signature
        assert_eq!(bin.release_title, "标题");
        assert_eq!(bin.release_notes, "说明");
        assert!(bin.compressed_download_url.is_none());
        assert_eq!(bin.compressed_size, 0);
    }

    #[test]
    fn parses_compressed_binary_fields_and_roundtrips_gzip() {
        use std::io::Write;
        let body = r#"{
            "version": "1.0.10",
            "binary": { "version": "1.0.10", "fileName": "TrovePalTools-windows-amd64-1.0.10.exe",
                        "sizeBytes": 12, "sha256": "bb",
                        "downloadUrl": "/api/public/app/binary/download",
                        "compressedDownloadUrl": "/api/public/app/binary/download?encoding=gz",
                        "compressedSizeBytes": 32,
                        "minisignSignature": "minisign-b64" }
        }"#;
        let resp: LatestResp = serde_json::from_str(body).expect("清单应可解析");
        let bin = resp.binary.expect("binary 段应存在");
        assert_eq!(
            bin.compressed_download_url.as_deref(),
            Some("/api/public/app/binary/download?encoding=gz")
        );
        assert_eq!(bin.compressed_size, 32);

        let payload = b"hello-update";
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(payload).unwrap();
        let gz = enc.finish().unwrap();
        let decoded = decompress_gzip_bounded(&gz, payload.len() as i64).expect("应能正常解压");
        assert_eq!(decoded, payload);
        assert!(decompress_gzip_bounded(&gz, (payload.len() - 1) as i64).is_err());
    }

    /// binary 缺失（服务器侧签名未就绪）= 已是最新,不得报错。
    #[test]
    fn missing_binary_is_no_update() {
        let resp: LatestResp =
            serde_json::from_str(r#"{"version":"1.0.3","binary":null}"#).expect("应可解析");
        assert!(resp.binary.is_none());
    }

    /// 模式语义:未知/空回落 Optional;minClientVersion 门槛压过一切 → Forced。
    #[test]
    fn effective_mode_semantics() {
        let p = |mode: &str, min: &str| UpdatePolicy {
            mode: mode.to_string(),
            min_client_version: min.to_string(),
        };
        assert_eq!(effective_mode(&p("", ""), "1.0.3"), UpdateMode::Optional);
        assert_eq!(effective_mode(&p("auto", ""), "1.0.3"), UpdateMode::Auto);
        assert_eq!(
            effective_mode(&p("reinstall", ""), "1.0.3"),
            UpdateMode::Reinstall
        );
        // 未知模式回落 Optional
        assert_eq!(effective_mode(&p("wat", ""), "1.0.3"), UpdateMode::Optional);
        // 门槛:低于 minClientVersion 一律 Forced(即使 mode=optional)
        assert_eq!(
            effective_mode(&p("optional", "1.0.4"), "1.0.3"),
            UpdateMode::Forced
        );
        // 已达门槛 → 尊重 mode
        assert_eq!(
            effective_mode(&p("optional", "1.0.3"), "1.0.3"),
            UpdateMode::Optional
        );
    }

    #[test]
    fn github_download_candidates_prepends_mirrors() {
        let raw = "https://github.com/liulianff/TrovePalTools/releases/download/v1.2.0/TrovePalTools.exe.gz";
        let list = github_download_candidates(raw, true);
        assert!(list.len() >= 2);
        assert!(list[0].ends_with(raw));
        assert_ne!(list[0], raw);
        assert_eq!(list.last().map(String::as_str), Some(raw));
    }

    #[test]
    fn github_download_candidates_skips_mirrors_when_unverified() {
        let raw = "https://github.com/liulianff/TrovePalTools/releases/download/v1.2.0/TrovePalTools.exe.gz";
        let list = github_download_candidates(raw, false);
        assert_eq!(list, vec![raw.to_string()]);
        // 即使设置了运行时自定义代理，无校验时也必须跳过镜像
        let list_rt = github_download_candidates_with_proxy(raw, false, "https://mirror.example.com/");
        assert_eq!(list_rt, vec![raw.to_string()]);
    }

    #[test]
    fn github_download_candidates_respects_runtime_proxy() {
        let raw = "https://github.com/liulianff/TrovePalTools/releases/download/v1.2.0/TrovePalTools.exe.gz";
        // 不带尾斜杠会自动补齐且不产生双斜杠，且优先于内置镜像
        let list = github_download_candidates_with_proxy(raw, true, "https://mirror.example.com");
        assert_eq!(list[0], format!("https://mirror.example.com/{raw}"));
        assert_eq!(list.last().map(String::as_str), Some(raw));
        // 带尾斜杠也不会出现双斜杠
        let list_slash = github_download_candidates_with_proxy(raw, true, "https://mirror.example.com/");
        assert_eq!(list_slash[0], format!("https://mirror.example.com/{raw}"));
        // direct / off 强制直连
        assert_eq!(github_download_candidates_with_proxy(raw, true, "direct"), vec![raw.to_string()]);
        assert_eq!(github_download_candidates_with_proxy(raw, true, "OFF"), vec![raw.to_string()]);
    }

    #[test]
    fn validate_github_proxy_accepts_and_rejects() {
        assert_eq!(validate_github_proxy("").unwrap(), "");
        assert_eq!(validate_github_proxy("  direct ").unwrap(), "direct");
        assert_eq!(validate_github_proxy("NONE").unwrap(), "none");
        assert_eq!(
            validate_github_proxy("https://mirror.example.com/").unwrap(),
            "https://mirror.example.com/"
        );
        assert!(validate_github_proxy("ftp://mirror.example.com/").is_err());
        assert!(validate_github_proxy("https://").is_err());
        assert!(validate_github_proxy("https://a b.com/").is_err());
    }

    #[test]
    fn parses_github_release_payload() {
        let body = r#"{
            "tag_name": "v1.2.0",
            "name": "TrovePalTools v1.2.0",
            "body": "Release notes",
            "assets": [
                {
                    "name": "TrovePalTools.exe",
                    "size": 123456,
                    "browser_download_url": "https://github.com/liulianff/TrovePalTools/releases/download/v1.2.0/TrovePalTools.exe",
                    "digest": "sha256:abcdef0123456789"
                },
                {
                    "name": "TrovePalTools.exe.gz",
                    "size": 45678,
                    "browser_download_url": "https://github.com/liulianff/TrovePalTools/releases/download/v1.2.0/TrovePalTools.exe.gz"
                },
                {
                    "name": "TrovePalTools-Setup-1.2.0.exe",
                    "size": 99999,
                    "browser_download_url": "https://github.com/liulianff/TrovePalTools/releases/download/v1.2.0/TrovePalTools-Setup-1.2.0.exe"
                }
            ]
        }"#;
        let rel: GithubRelease = serde_json::from_str(body).expect("GitHub Release 应可解析");
        let upd = parse_github_release(rel, "1.1.1")
            .expect("解析应成功")
            .expect("应识别为新版本");
        assert_eq!(upd.version, "1.2.0");
        assert_eq!(upd.file_name, "TrovePalTools.exe");
        assert_eq!(upd.size, 123456);
        assert_eq!(upd.sha256, "abcdef0123456789");
        assert_eq!(upd.compressed_size, 45678);
        assert!(upd.compressed_url.ends_with("TrovePalTools.exe.gz"));
        assert_eq!(upd.source, UpdateSource::GitHub);
        assert!(parse_github_release(
            serde_json::from_str(body).unwrap(),
            "1.2.0"
        )
        .unwrap()
        .is_none());
    }
}
