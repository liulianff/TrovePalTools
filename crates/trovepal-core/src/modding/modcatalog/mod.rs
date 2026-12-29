//! Trovesaurus 模组目录：抓取、解析、热门联表与下载。
//!
//! - `mods-all` 是完整目录（约 3.4 MB / 5500 条，含作者、描述、图片、最新文件）。
//! - `mods-hot` 只有 25 条引用（`modid` / `modfile_id` / 近期下载数），需要和
//!   `mods-all` 联表才能得到名称、作者和可下载文件。
//! - 下载走 `POST /client/download-init.php`（`ModID` + `FileID`），响应体就是
//!   附件字节（zip / tmod），没有单独的直链。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::TimeZone;
use md5::{Digest, Md5};
use serde::Deserialize;

use crate::appdata;
use crate::diag;

pub const API_ALL: &str = "https://trovesaurus.com/api/mods-all";
pub const API_HOT: &str = "https://trovesaurus.com/api/mods-hot";
pub const API_HASHES_TO_MODS: &str = "https://trovesaurus.com/api/mods-hashes-to-mods";
pub const DOWNLOAD_INIT: &str = "https://trovesaurus.com/client/download-init.php";

/// JSON 体积上限（正常约 3.4 MB；防止异常响应把内存打满）
const MAX_JSON_BYTES: usize = 24 << 20;
/// 单个模组文件上限（与 modimport 的 MAX_TMOD_BYTES 对齐）
const MAX_MOD_BYTES: u64 = 512 << 20;

/// One catalog download's safe cancellation boundary. Once import/replacement
/// begins, cancellation is rejected so the on-disk transaction can finish.
#[derive(Debug)]
pub struct CatalogDownloadControl {
    phase: AtomicU8,
}

impl CatalogDownloadControl {
    const DOWNLOADING: u8 = 0;
    const IMPORTING: u8 = 1;
    const FINISHED: u8 = 2;
    const CANCELLED: u8 = 3;

    pub fn new() -> Self {
        Self {
            phase: AtomicU8::new(Self::DOWNLOADING),
        }
    }

    /// Returns true only when cancellation wins before the import transaction.
    pub fn request_cancel(&self) -> bool {
        self.phase
            .compare_exchange(
                Self::DOWNLOADING,
                Self::CANCELLED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub fn is_cancelled(&self) -> bool {
        self.phase.load(Ordering::Acquire) == Self::CANCELLED
    }

    pub fn is_importing(&self) -> bool {
        self.phase.load(Ordering::Acquire) == Self::IMPORTING
    }

    /// Atomically closes the cancellation window before any target files change.
    pub fn begin_import(&self) -> bool {
        self.phase
            .compare_exchange(
                Self::DOWNLOADING,
                Self::IMPORTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
    }

    pub fn finish(&self) {
        self.phase.store(Self::FINISHED, Ordering::Release);
    }
}

impl Default for CatalogDownloadControl {
    fn default() -> Self {
        Self::new()
    }
}
/// 缩略图上限（Trovesaurus 的 `_m` 图通常几十 KB）
const MAX_IMAGE_BYTES: usize = 12 << 20;
/// 完整目录的本地缓存有效期；过期后联网刷新，失败仍回退到旧缓存。
const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);
const CACHE_ALL: &str = "mods-all.json";
const CACHE_HOT: &str = "mods-hot.json";

/// 一次目录加载结果（网络或本地缓存）。
#[derive(Debug, Clone)]
pub struct CatalogData {
    pub all: Vec<CatalogMod>,
    pub hot: Vec<CatalogMod>,
    /// true = 至少完整目录来自本地缓存（可能是过期回退）
    pub from_cache: bool,
    pub all_fetched_at: i64,
    pub hot_fetched_at: i64,
}

impl CatalogData {
    /// 把热门标注（近期下载数 / 热门 fileid）合并进完整目录。
    /// UI 用统一列表：热门模组不再单独展示，只带「热门」标记。
    pub fn merge_hot_into_all(&mut self) {
        let by_id: HashMap<&str, (Option<u64>, Option<String>)> = self
            .hot
            .iter()
            .map(|m| (m.id.as_str(), (m.hot_downloads, m.hot_file_id.clone())))
            .collect();
        for m in &mut self.all {
            if let Some((downloads, file_id)) = by_id.get(m.id.as_str()) {
                m.hot_downloads = *downloads;
                m.hot_file_id = file_id.clone();
            }
        }
    }
}

/// 完整目录里出现过的类型及数量（数量降序，供筛选 chips 排布）。
pub fn kind_counts(all: &[CatalogMod]) -> Vec<(String, usize)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for m in all {
        if m.kind.is_empty() {
            continue;
        }
        *counts.entry(m.kind.as_str()).or_default() += 1;
    }
    let mut out: Vec<(String, usize)> = counts
        .into_iter()
        .map(|(k, n)| (k.to_string(), n))
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    out
}

const USER_AGENT: &str = concat!("TroveTools/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CatalogAuthor {
    #[serde(rename = "ID", default)]
    pub id: String,
    #[serde(rename = "Username", default)]
    pub username: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CatalogFile {
    #[serde(rename = "modid", default)]
    pub mod_id: String,
    #[serde(rename = "fileid", default)]
    pub file_id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub downloads: String,
    #[serde(default)]
    pub changes: String,
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub hash: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct CatalogMod {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub subtype: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub date: String,
    #[serde(rename = "totaldownloads", default)]
    pub total_downloads_raw: String,
    #[serde(default)]
    pub image: String,
    #[serde(default)]
    pub likes: String,
    #[serde(default)]
    pub obsolete: String,
    #[serde(default, deserialize_with = "deserialize_author")]
    pub author: Option<CatalogAuthor>,
    #[serde(default)]
    pub downloads: Vec<CatalogFile>,
    /// `mods-hot` 的近期下载数；只对热门列表有值，不参与 JSON 解析。
    #[serde(skip)]
    pub hot_downloads: Option<u64>,
    /// `mods-hot` 指定的 fileid；目录快照没有该文件时下载仍退回最新文件。
    #[serde(skip)]
    pub hot_file_id: Option<String>,
}

/// `author` 正常是对象，但目录里存在 `""`（旧数据）或 null；三种都容忍。
fn deserialize_author<'de, D>(d: D) -> Result<Option<CatalogAuthor>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(d)?;
    if value.is_object() {
        serde_json::from_value(value)
            .map(Some)
            .map_err(serde::de::Error::custom)
    } else {
        Ok(None)
    }
}

impl CatalogMod {
    pub fn author_name(&self) -> &str {
        self.author
            .as_ref()
            .map(|a| a.username.as_str())
            .unwrap_or("")
    }

    pub fn total_downloads(&self) -> u64 {
        parse_count(&self.total_downloads_raw)
    }

    pub fn is_obsolete(&self) -> bool {
        self.obsolete == "1"
    }

    /// 是否在热门名单里（近期有下载数标注）
    pub fn is_hot(&self) -> bool {
        self.hot_downloads.is_some()
    }

    /// 最新文件（按上传时间；目录接口每个模组通常只带最新一条）。
    pub fn latest_file(&self) -> Option<&CatalogFile> {
        self.downloads.iter().max_by_key(|f| parse_count(&f.date))
    }

    /// 热门引用里的 fileid 可能不在当前目录的最新文件里（目录是快照）。
    /// 精确命中就用它，否则退回最新文件——热门列表下载到的仍是当前版本。
    pub fn file_for(&self, file_id: &str) -> Option<&CatalogFile> {
        self.downloads
            .iter()
            .find(|f| f.file_id == file_id)
            .or_else(|| self.latest_file())
    }

    /// 当前列表上下文要下载的文件：热门项优先用热门 fileid，其余用最新文件。
    pub fn selected_file(&self) -> Option<&CatalogFile> {
        self.selected_file_with_hot(None)
    }

    /// 供未就地合并热门标注的共享目录副本按旁路 `hot_file_id` 选文件。
    pub fn selected_file_with_hot(&self, hot_file_id: Option<&str>) -> Option<&CatalogFile> {
        match hot_file_id.or(self.hot_file_id.as_deref()) {
            Some(id) => self.file_for(id),
            None => self.latest_file(),
        }
    }

    pub fn image_url(&self) -> Option<&str> {
        let url = self.image.trim();
        url.starts_with("https://").then_some(url)
    }

    pub fn web_url(&self) -> String {
        format!("https://trovesaurus.com/mod={}", self.id)
    }

    /// 最新文件更新时间戳（Unix 秒）：优先取最新文件的 `date`，
    /// 无文件或文件日期无效时回退到模组条目的 `date`。
    pub fn latest_timestamp(&self) -> u64 {
        let file_ts = self
            .latest_file()
            .map(|f| parse_count(&f.date))
            .unwrap_or(0);
        if file_ts > 0 {
            file_ts
        } else {
            parse_count(&self.date)
        }
    }

    pub fn date_label(&self) -> String {
        let ts = self.latest_timestamp();
        if ts == 0 {
            return String::new();
        }
        i64::try_from(ts)
            .ok()
            .and_then(|secs| chrono::Local.timestamp_opt(secs, 0).single())
            .map(|dt| dt.format("%Y-%m-%d").to_string())
            .unwrap_or_default()
    }
}

/// `mods-hot` 的单条引用（不含名称/描述，需与完整目录联表）。
///
/// 公开给目录页的 SWR 刷新：热门只有 KB 级，缓存未过期时后台只拉它，
/// 由 [`apply_hot_refs`] 就地合并进当前完整目录。
#[derive(Debug, Clone, Default, Deserialize)]
pub struct HotRef {
    /// 热门文件 id（可能是目录快照里没有的更新文件）
    #[serde(default)]
    pub modfile_id: String,
    #[serde(default)]
    pub modid: String,
    /// 近期下载数（接口里是字符串）
    #[serde(default)]
    pub downloads: String,
}

/// 共享 HTTP 客户端:连接池与 TLS 会话跨请求复用。
///
/// 过去每次请求 `http(timeout)` 新建 client——目录页缩略图每 400ms 最多 8 张,
/// 每张各建各的连接池、各做一次 TLS 握手,连续滚动浏览时这是加载慢的大头。
/// client 本身不再设整体超时(那会写死在构造器里),改由各请求
/// `RequestBuilder::timeout` 逐个设置,语义与原来一致。
fn http() -> reqwest::blocking::Client {
    static CLIENT: LazyLock<reqwest::blocking::Client> = LazyLock::new(|| {
        reqwest::blocking::Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    });
    // Client 内部是 Arc,clone 只加引用计数
    CLIENT.clone()
}

fn get_bytes(
    client: &reqwest::blocking::Client,
    url: &str,
    max: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let resp = client
        .get(url)
        .timeout(timeout)
        .send()
        .map_err(|e| diag::net_failure("catalog", "拉取模组目录", url, &e))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        diag::http_failure("catalog", "拉取模组目录", url, status, &body);
        return Err(format!("请求 {url} 失败: HTTP {status}"));
    }
    let bytes = resp.bytes().map_err(|e| {
        diag::error(
            "catalog",
            format!(
                "读取目录响应失败 url={} limit={max} err={e}",
                diag::redact_url(url)
            ),
        );
        format!("读取 {url} 响应失败: {e}")
    })?;
    if bytes.len() > max {
        diag::error(
            "catalog",
            format!(
                "目录响应过大 url={} bytes={} limit={max}",
                diag::redact_url(url),
                bytes.len()
            ),
        );
        return Err(format!("{url} 响应过大（{} 字节）", bytes.len()));
    }
    Ok(bytes.to_vec())
}

/// 拉取完整目录，按总下载量降序（同量按名称）排序。
pub fn fetch_all() -> Result<Vec<CatalogMod>, String> {
    let client = http();
    let bytes = get_bytes(&client, API_ALL, MAX_JSON_BYTES, Duration::from_secs(60))?;
    parse_all(&bytes).map_err(|e| {
        diag::error(
            "catalog",
            format!(
                "解析完整目录失败 url={} err={e} body={}",
                diag::redact_url(API_ALL),
                diag::snippet(&String::from_utf8_lossy(&bytes), 300)
            ),
        );
        e
    })
}

/// 拉取热门引用并和完整目录联表，保持接口返回顺序。
pub fn fetch_hot(all: &[CatalogMod]) -> Result<Vec<CatalogMod>, String> {
    let client = http();
    let bytes = get_bytes(&client, API_HOT, MAX_JSON_BYTES, Duration::from_secs(30))?;
    parse_hot(&bytes, all).map_err(|e| {
        diag::error(
            "catalog",
            format!(
                "解析热门目录失败 url={} err={e} body={}",
                diag::redact_url(API_HOT),
                diag::snippet(&String::from_utf8_lossy(&bytes), 300)
            ),
        );
        e
    })
}

/// 一次拉取（完整目录 + 热门）。热门依赖完整目录，所以先取 all。
pub fn fetch_catalog() -> Result<(Vec<CatalogMod>, Vec<CatalogMod>), String> {
    let all = fetch_all()?;
    let hot = fetch_hot(&all)?;
    Ok((all, hot))
}

/// 带本地缓存的目录加载。
///
/// - `force=false` 且完整目录缓存未过期（6h）：直接读盘，热门列表只发一个
///   1 KB 级的请求；热门请求失败时回退到缓存。
/// - `force=true` 或缓存过期：联网拉完整目录；失败时回退到过期缓存。
/// - 缓存写盘是原子替换（`.tmp` → rename），启动时不会读到半个 JSON。
pub fn load_catalog(force: bool) -> Result<CatalogData, String> {
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录缓存失败: {e}"))?;
    let all_cached = read_cache(&dir, CACHE_ALL);
    let hot_cached = read_cache(&dir, CACHE_HOT);

    if !force {
        if let Some((all_bytes, all_ts)) = &all_cached {
            let fresh = cache_age(*all_ts)
                .map(|age| age < CACHE_TTL)
                .unwrap_or(false);
            if fresh {
                if let Ok(all) = parse_all(all_bytes) {
                    let (hot, hot_ts) = refresh_hot_cached(&dir, &all, hot_cached.as_ref());
                    return Ok(CatalogData {
                        all,
                        hot,
                        from_cache: true,
                        all_fetched_at: *all_ts,
                        hot_fetched_at: hot_ts,
                    });
                }
            }
        }
    }

    match fetch_network(&dir, hot_cached.as_ref()) {
        Ok(data) => Ok(data),
        Err(net_err) => {
            // 联网失败：旧的完整目录 + 热门缓存仍可用，比空白页好
            if let Some((all_bytes, all_ts)) = all_cached {
                if let Ok(all) = parse_all(&all_bytes) {
                    let (hot, hot_ts) = match hot_cached {
                        Some((hot_bytes, hot_ts)) => {
                            (parse_hot(&hot_bytes, &all).unwrap_or_default(), hot_ts)
                        }
                        None => (Vec::new(), 0),
                    };
                    // 旧缓存可用时记录降级原因，便于排查目录过期。
                    diag::warn(
                        "catalog",
                        format!(
                            "联网失败回退旧缓存 reason={net_err} cache_ts={all_ts} cache_time={}",
                            epoch_label(all_ts)
                        ),
                    );
                    return Ok(CatalogData {
                        all,
                        hot,
                        from_cache: true,
                        all_fetched_at: all_ts,
                        hot_fetched_at: hot_ts,
                    });
                }
            }
            diag::error(
                "catalog",
                format!("联网失败且完整目录缓存不可用 reason={net_err}"),
            );
            Err(net_err)
        }
    }
}

fn fetch_network(dir: &Path, hot_cached: Option<&(Vec<u8>, i64)>) -> Result<CatalogData, String> {
    let client = http();
    let all_bytes = get_bytes(&client, API_ALL, MAX_JSON_BYTES, Duration::from_secs(60))?;
    let all = parse_all(&all_bytes)?;
    let all_ts = write_cache(dir, CACHE_ALL, &all_bytes)?;

    // 热门只有几十字节；即使失败也不该拖垮“全部”目录。
    let (hot, hot_ts) = match get_bytes(&client, API_HOT, MAX_JSON_BYTES, Duration::from_secs(60))
        .and_then(|bytes| parse_hot(&bytes, &all).map(|hot| (hot, bytes)))
    {
        Ok((hot, bytes)) => {
            let ts = write_cache(dir, CACHE_HOT, &bytes).unwrap_or_else(|_| now_ts());
            (hot, ts)
        }
        Err(_) => match hot_cached {
            Some((bytes, ts)) => (parse_hot(bytes, &all).unwrap_or_default(), *ts),
            None => (Vec::new(), 0),
        },
    };

    Ok(CatalogData {
        all,
        hot,
        from_cache: false,
        all_fetched_at: all_ts,
        hot_fetched_at: hot_ts,
    })
}

fn refresh_hot_cached(
    dir: &Path,
    all: &[CatalogMod],
    hot_cached: Option<&(Vec<u8>, i64)>,
) -> (Vec<CatalogMod>, i64) {
    let client = http();
    if let Ok(bytes) = get_bytes(&client, API_HOT, MAX_JSON_BYTES, Duration::from_secs(20)) {
        if let Ok(hot) = parse_hot(&bytes, all) {
            let ts = write_cache(dir, CACHE_HOT, &bytes).unwrap_or_else(|_| now_ts());
            return (hot, ts);
        }
    }
    match hot_cached {
        Some((bytes, ts)) => (parse_hot(bytes, all).unwrap_or_default(), *ts),
        None => (Vec::new(), 0),
    }
}

/// 只读磁盘缓存，**永不联网**。
///
/// 目录页首屏专用：缓存存在就先渲染（热门标记用缓存里的 `mods-hot` 联表），
/// 联网刷新交给 [`refresh_catalog_full`] / [`refresh_catalog_hot`] 在后台做。
/// 缓存缺失或 JSON 损坏返回 `None`（调用方回退到联网路径）。
pub fn load_catalog_cached() -> Option<CatalogData> {
    let dir = cache_dir().ok()?;
    cached_from_dir(&dir)
}

fn cached_from_dir(dir: &Path) -> Option<CatalogData> {
    let (all, all_ts) = read_cache_parsed_all(dir)?;
    let (hot, hot_ts) = match read_cache(dir, CACHE_HOT) {
        Some((bytes, ts)) => (parse_hot(&bytes, &all).unwrap_or_default(), ts),
        None => (Vec::new(), 0),
    };
    Some(CatalogData {
        all: all.to_vec(),
        hot,
        from_cache: true,
        all_fetched_at: all_ts,
        hot_fetched_at: hot_ts,
    })
}

/// 跨模组页与目录页共享的只读目录切片（热门 fileid 走旁路映射，免整表 clone）。
pub struct UpdateCatalog {
    pub all: Arc<[CatalogMod]>,
    pub hot_file_ids: HashMap<String, String>,
}

/// 模组页更新检测专用：只读共享 `Arc<[CatalogMod]>` 与上次缓存的热门文件映射。
pub fn load_update_catalog_shared() -> Result<UpdateCatalog, String> {
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录缓存失败: {e}"))?;
    update_catalog_shared_from_dir(&dir, || {
        get_bytes(&http(), API_ALL, MAX_JSON_BYTES, Duration::from_secs(60))
    })
}

/// 模组页只需要完整目录及上次已知的热门文件选择，不等待热门榜单联网刷新。
pub fn load_update_catalog() -> Result<Vec<CatalogMod>, String> {
    let shared = load_update_catalog_shared()?;
    let mut all = shared.all.to_vec();
    if let Ok(dir) = cache_dir() {
        if let Some((bytes, _)) = read_cache(&dir, CACHE_HOT) {
            if let Ok(refs) = parse_hot_refs(&bytes) {
                apply_hot_refs(&mut all, &refs);
            }
        }
    }
    Ok(all)
}

fn update_catalog_shared_from_dir(
    dir: &Path,
    fetch: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<UpdateCatalog, String> {
    let cached = read_cache_parsed_all(dir);
    let fresh = cached
        .as_ref()
        .filter(|(_, ts)| cache_is_fresh(*ts))
        .map(|(all, _)| Arc::clone(all));
    let all = match fresh {
        Some(all) => all,
        None => match fetch().and_then(|bytes| {
            let all = parse_all_arc(&bytes)?;
            if let Err(err) = write_cache(dir, CACHE_ALL, &bytes) {
                diag::warn("catalog", err);
            }
            Ok(all)
        }) {
            Ok(all) => all,
            Err(err) => {
                let Some((all, _)) = cached else {
                    return Err(err);
                };
                diag::warn("catalog", format!("更新检测回退旧目录: {err}"));
                all
            }
        },
    };
    let mut hot_file_ids = HashMap::new();
    if let Some((bytes, _)) = read_cache(dir, CACHE_HOT) {
        if let Ok(refs) = parse_hot_refs(&bytes) {
            for r in refs {
                hot_file_ids.insert(r.modid, r.modfile_id);
            }
        }
    }
    Ok(UpdateCatalog { all, hot_file_ids })
}

#[cfg(test)]
fn update_catalog_from_dir(
    dir: &Path,
    fetch: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<Vec<CatalogMod>, String> {
    let shared = update_catalog_shared_from_dir(dir, fetch)?;
    let mut all = shared.all.to_vec();
    if let Some((bytes, _)) = read_cache(dir, CACHE_HOT) {
        if let Ok(refs) = parse_hot_refs(&bytes) {
            apply_hot_refs(&mut all, &refs);
        }
    }
    Ok(all)
}

/// 联网刷新完整目录（约 3.4 MB）并写缓存；热门失败时回退旧热缓存。
///
/// 与 [`load_catalog`] 的区别：这里**不做缓存命中短路**，永远走网络。
/// 目录页在后台线程调用，失败时继续显示已渲染的缓存，不阻塞首屏。
pub fn refresh_catalog_full() -> Result<CatalogData, String> {
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录缓存失败: {e}"))?;
    let hot_cached = read_cache(&dir, CACHE_HOT);
    fetch_network(&dir, hot_cached.as_ref())
}

/// 联网只刷新热门引用（KB 级）并写热缓存。
///
/// 返回原始引用，由调用方用 [`apply_hot_refs`] 就地合并进当前完整目录——
/// 避免为了联表把 5500 条目录整份 clone 进后台任务。
pub fn refresh_catalog_hot() -> Result<Vec<HotRef>, String> {
    let dir = cache_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录缓存失败: {e}"))?;
    let client = http();
    let bytes = get_bytes(&client, API_HOT, MAX_JSON_BYTES, Duration::from_secs(20))?;
    let refs = parse_hot_refs(&bytes)?;
    // 写缓存失败不影响本次刷新（下次仍可用旧热缓存或再拉）
    let _ = write_cache(&dir, CACHE_HOT, &bytes);
    Ok(refs)
}

/// 把热门引用就地合并进完整目录：先清空全部旧热门标注（避免下榜残留），
/// 再按 modid 标注；目录里不存在的 modid 直接跳过（与 `hot_from_refs` 同语义）。
pub fn apply_hot_refs(all: &mut [CatalogMod], refs: &[HotRef]) {
    let mut by_id: HashMap<&str, &HotRef> = HashMap::with_capacity(refs.len());
    for r in refs {
        by_id.insert(r.modid.as_str(), r);
    }
    for m in all.iter_mut() {
        if let Some(r) = by_id.get(m.id.as_str()) {
            m.hot_downloads = Some(parse_count(&r.downloads));
            m.hot_file_id = Some(r.modfile_id.clone());
        } else {
            m.hot_downloads = None;
            m.hot_file_id = None;
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileKey {
    path: PathBuf,
    len: u64,
    modified: SystemTime,
}

// 完整 JSON 与热门引用独立更新。只保留一份未合并热门数据的 `Arc<[CatalogMod]>`，
// 磁盘路径按 `(len, modified)` 命中时免去 3.4 MB 重复读盘，原文字节比对识别同秒替换。
struct ParsedCatalog {
    file: Option<FileKey>,
    source: Vec<u8>,
    items: Arc<[CatalogMod]>,
}

impl Default for ParsedCatalog {
    fn default() -> Self {
        Self {
            file: None,
            source: Vec::new(),
            items: Arc::from([]),
        }
    }
}

impl ParsedCatalog {
    fn get_arc(&mut self, bytes: &[u8]) -> Result<Arc<[CatalogMod]>, String> {
        if !self.source.is_empty() && self.source == bytes {
            return Ok(Arc::clone(&self.items));
        }
        let items: Arc<[CatalogMod]> = parse_uncached(bytes)?.into();
        self.file = None;
        if bytes.len() <= 8 * 1024 * 1024 {
            self.source = bytes.to_vec();
            self.items = Arc::clone(&items);
        }
        Ok(items)
    }

    fn get_cached_file(&mut self, path: &Path) -> Option<(Arc<[CatalogMod]>, i64)> {
        let md = std::fs::metadata(path).ok()?;
        let modified = md.modified().ok()?;
        let ts = modified.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let len = md.len();
        if self
            .file
            .as_ref()
            .is_some_and(|k| k.path == path && k.len == len && k.modified == modified)
            && !self.items.is_empty()
        {
            return Some((Arc::clone(&self.items), ts));
        }
        let bytes = std::fs::read(path).ok()?;
        let items = self.get_arc(&bytes).ok()?;
        if bytes.len() <= 8 * 1024 * 1024 {
            self.file = Some(FileKey {
                path: path.to_path_buf(),
                len,
                modified,
            });
        }
        Some((items, ts))
    }

    fn clear(&mut self) {
        self.file = None;
        self.source = Vec::new();
        self.items = Arc::from([]);
    }
}

static LAST_PARSED_CATALOG: LazyLock<Mutex<ParsedCatalog>> = LazyLock::new(Default::default);

fn parse_all_arc(bytes: &[u8]) -> Result<Arc<[CatalogMod]>, String> {
    LAST_PARSED_CATALOG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_arc(bytes)
}

fn read_cache_parsed_all(dir: &Path) -> Option<(Arc<[CatalogMod]>, i64)> {
    let path = cache_path(dir, CACHE_ALL);
    LAST_PARSED_CATALOG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_cached_file(&path)
}

fn parse_all(bytes: &[u8]) -> Result<Vec<CatalogMod>, String> {
    parse_all_arc(bytes).map(|items| items.to_vec())
}

/// 释放进程级目录解析缓存（窗口隐藏或离开目录页时回收内存）。
pub fn clear_parsed_catalog_cache() {
    LAST_PARSED_CATALOG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

fn parse_uncached(bytes: &[u8]) -> Result<Vec<CatalogMod>, String> {
    let mut mods: Vec<CatalogMod> =
        serde_json::from_slice(bytes).map_err(|e| format!("解析模组目录失败: {e}"))?;
    normalize_mods(&mut mods);
    mods.sort_by(|a, b| {
        b.total_downloads()
            .cmp(&a.total_downloads())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(mods)
}

fn parse_hot(bytes: &[u8], all: &[CatalogMod]) -> Result<Vec<CatalogMod>, String> {
    let refs = parse_hot_refs(bytes)?;
    Ok(hot_from_refs(all, &refs))
}

fn parse_hot_refs(bytes: &[u8]) -> Result<Vec<HotRef>, String> {
    serde_json::from_slice(bytes).map_err(|e| format!("解析热门目录失败: {e}"))
}

fn cache_dir() -> Result<PathBuf, String> {
    appdata::ensure()
        .map(|d| d.join("cache").join("trovesaurus"))
        .map_err(|e| format!("定位目录缓存失败: {e}"))
}

fn cache_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

fn read_cache(dir: &Path, name: &str) -> Option<(Vec<u8>, i64)> {
    let path = cache_path(dir, name);
    let bytes = std::fs::read(&path).ok()?;
    let ts = std::fs::metadata(&path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    Some((bytes, ts))
}

fn write_cache(dir: &Path, name: &str, bytes: &[u8]) -> Result<i64, String> {
    let path = cache_path(dir, name);
    // 目录页与模组更新检测可能同时完成，避免两个写入者共用同一个临时文件。
    static WRITER: Mutex<()> = Mutex::new(());
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("写目录缓存失败: {e}"))?;
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&tmp, &path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换目录缓存失败: {e}")
    })?;
    if name == CACHE_ALL {
        LAST_PARSED_CATALOG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .file = None;
    }
    Ok(now_ts())
}

fn cache_age(fetched_at: i64) -> Option<Duration> {
    let age = now_ts() - fetched_at;
    (age >= 0).then(|| Duration::from_secs(age as u64))
}

/// 完整目录缓存是否仍在有效期（`CACHE_TTL`，6 小时）内。
///
/// 目录页据此决定后台刷新只拉热门（KB 级）还是完整目录（3.4 MB 级）；
/// 时间戳缺失/时钟回拨按“过期”处理，走完整刷新。
pub fn cache_is_fresh(fetched_at: i64) -> bool {
    cache_age(fetched_at)
        .map(|age| age < CACHE_TTL)
        .unwrap_or(false)
}

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hot_from_refs(all: &[CatalogMod], refs: &[HotRef]) -> Vec<CatalogMod> {
    let by_id: HashMap<&str, &CatalogMod> = all.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut out = Vec::with_capacity(refs.len());
    for r in refs {
        let Some(m) = by_id.get(r.modid.as_str()) else {
            continue;
        };
        let mut item = (*m).clone();
        item.hot_downloads = Some(parse_count(&r.downloads));
        item.hot_file_id = Some(r.modfile_id.clone());
        out.push(item);
    }
    out
}

fn normalize_mods(mods: &mut Vec<CatalogMod>) {
    for m in mods.iter_mut() {
        m.id = m.id.trim().to_string();
        m.name = m.name.trim().to_string();
        m.kind = m.kind.trim().to_string();
        m.subtype = m.subtype.trim().to_string();
        m.description = plain_text(&m.description);
        m.image = m.image.trim().to_string();
        m.hot_downloads = None;
        m.hot_file_id = None;
        for f in &mut m.downloads {
            f.format = f.format.trim().to_ascii_lowercase();
            f.changes = plain_text(&f.changes);
        }
    }
    mods.retain(|m| !m.id.is_empty());
}

/// 把 Trovesaurus 的富文本描述压成单行纯文本（去标签、解常见实体、折叠空白）。
pub fn plain_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        // 只识别短实体，避免把普通文本里的 & 当成实体开头一路找下去
        if let Some(semi) = rest.find(';').filter(|&i| i <= 10) {
            let ent = &rest[1..semi];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => ent.strip_prefix('#').and_then(|n| {
                    if let Some(hex) = n.strip_prefix('x').or_else(|| n.strip_prefix('X')) {
                        u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
                    } else {
                        n.parse::<u32>().ok().and_then(char::from_u32)
                    }
                }),
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &rest[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

/// 数字字段（API 里下载量/日期都是字符串）。
pub fn parse_count(s: &str) -> u64 {
    s.trim().parse().unwrap_or(0)
}

/// 仅缓存成功应答。未收录的哈希短期复用，允许新发布的模组随后被识别。
struct Resolution {
    id: Option<String>,
    expires: std::time::Instant,
}

#[derive(Default)]
struct HashResolver {
    entries: Mutex<HashMap<String, Resolution>>,
    // 反查在后台线程执行。网络等待期间不占用 entries，页面仍可读取已有结果。
    fetch_lock: Mutex<()>,
}

const MAX_RESOLUTIONS: usize = 16_384;
const UNKNOWN_TTL: Duration = Duration::from_secs(5 * 60);

impl HashResolver {
    fn lookup(&self, hashes: &[String]) -> (HashMap<String, String>, Vec<String>) {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let mut hits = HashMap::new();
        let mut missing = Vec::new();
        for hash in hashes {
            let hash = hash.to_ascii_lowercase();
            if let Some(entry) = entries.get(&hash).filter(|e| e.expires > now) {
                if let Some(id) = &entry.id {
                    hits.insert(hash, id.clone());
                }
            } else {
                missing.push(hash);
            }
        }
        (hits, missing)
    }

    fn resolve(
        &self,
        hashes: &[String],
        fetch: impl Fn(&[String]) -> Option<HashMap<String, String>>,
    ) -> Option<HashMap<String, String>> {
        let (mut hits, mut missing) = self.lookup(hashes);
        missing.sort_unstable();
        missing.dedup();
        for batch in missing.chunks(200) {
            let _fetch = self.fetch_lock.lock().unwrap_or_else(|e| e.into_inner());
            // 等待时另一页可能已反查同一批。失败只重试未完成的批次。
            let (ready, pending) = self.lookup(batch);
            hits.extend(ready);
            if pending.is_empty() {
                continue;
            }
            let mut response = fetch(&pending)?;
            let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let now = std::time::Instant::now();
            if entries.len() + pending.len() > MAX_RESOLUTIONS {
                entries.retain(|_, e| e.expires > now);
                if entries.len() + pending.len() > MAX_RESOLUTIONS {
                    entries.clear();
                }
            }
            for hash in pending {
                let id = response.remove(&hash);
                let ttl = if let Some(value) = &id {
                    hits.insert(hash.clone(), value.clone());
                    CACHE_TTL
                } else {
                    UNKNOWN_TTL
                };
                entries.insert(
                    hash,
                    Resolution {
                        id,
                        expires: now + ttl,
                    },
                );
            }
        }
        Some(hits)
    }
}

static RESOLVER: LazyLock<HashResolver> = LazyLock::new(HashResolver::default);

/// 所有请求的哈希都已查过才返回完整结果。只读内存，不发网络。
pub fn peek_resolve_hashes(hashes: &[String]) -> Option<HashMap<String, String>> {
    let (hits, missing) = RESOLVER.lookup(hashes);
    missing.is_empty().then_some(hits)
}

/// 只补查新增和过期的哈希，删除模组或切换目标不会带入其它目标的结果。
pub fn resolve_hashes_cached(hashes: &[String]) -> Option<HashMap<String, String>> {
    RESOLVER.resolve(hashes, resolve_hashes)
}

/// 模组的目录页安装态(行内徽章用)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModInstallState {
    /// 本地装有该模组的任一版本(哈希被服务端反查到该 mod id)
    pub installed: bool,
    /// 已安装但没有任一副本对应当前最新文件
    pub needs_update: bool,
    /// 命中的本地副本文件名(不含扩展名):「更新」按钮用它定位要替换的旧文件
    pub local_stem: Option<String>,
}

/// 批量反查内容哈希:`{哈希(小写) -> mod id}`。
///
/// `None` = 服务端没应答(网络失败/非 200)——调用方据此区分「这些哈希都不是
/// Trovesaurus 模组」与「没查成」,失败绝不能缓存成「什么都没装」。每批 200 个
/// (接口上限),哈希为 32-hex + 逗号,天然无需 URL 编码。
pub fn resolve_hashes(hashes: &[String]) -> Option<HashMap<String, String>> {
    if hashes.is_empty() {
        return Some(HashMap::new());
    }
    let client = http();
    let mut out: HashMap<String, String> = HashMap::new();
    for batch in hashes.chunks(200) {
        let joined = batch.join(",");
        let resp = match client
            .post(API_HASHES_TO_MODS)
            .timeout(Duration::from_secs(10))
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(format!("hashes={joined}"))
            .send()
        {
            Ok(resp) => resp,
            Err(e) => {
                diag::net_failure("catalog", "反查已装模组", API_HASHES_TO_MODS, &e);
                return None;
            }
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let body = resp.text().unwrap_or_default();
            diag::http_failure("catalog", "反查已装模组", API_HASHES_TO_MODS, status, &body);
            return None;
        }
        let body = match resp.bytes() {
            Ok(body) => body,
            Err(e) => {
                diag::net_failure("catalog", "反查已装模组", API_HASHES_TO_MODS, &e);
                return None;
            }
        };
        let map: HashMap<String, serde_json::Value> = match serde_json::from_slice(&body) {
            Ok(map) => map,
            Err(e) => {
                diag::parse_failure(
                    "catalog",
                    "反查已装模组",
                    API_HASHES_TO_MODS,
                    &e,
                    &String::from_utf8_lossy(&body),
                );
                return None;
            }
        };
        for (h, id) in map {
            let id = match id {
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::String(s) => s,
                _ => continue,
            };
            out.insert(h.to_lowercase(), id);
        }
    }
    Some(out)
}

/// 目录页安装态纯函数:拿「本地内容哈希表」与「服务端反查结果(可选)」,
/// 对每个目录项判定 已安装/需更新。
///
/// - `resolved = Some`:完整模式。反查到该 mod id 的本地哈希即 `installed`;
///   其中任一哈希等于该 mod 当前要下载文件的哈希则不缺更新
///   (多个本地副本,任一是最新即算最新)。
/// - `resolved = None`:降级模式。只有「本地哈希直接命中最新文件」能确认
///   「已安装且最新」;过期安装识别不出来,但绝不会误标。
pub fn install_states(
    all: &[CatalogMod],
    local: &HashMap<String, String>,
    resolved: Option<&HashMap<String, String>>,
) -> HashMap<String, ModInstallState> {
    install_states_with_hot(all, local, resolved, None)
}

/// 支持旁路传入 `hot_file_ids`（`mod_id -> hot_file_id`），用于共享只读目录切片。
pub fn install_states_with_hot(
    all: &[CatalogMod],
    local: &HashMap<String, String>,
    resolved: Option<&HashMap<String, String>>,
    hot_file_ids: Option<&HashMap<String, String>>,
) -> HashMap<String, ModInstallState> {
    let mut out: HashMap<String, ModInstallState> = HashMap::new();
    // 哈希 → 本地文件名(定位更新时要替换的旧副本)
    let hash_to_stem: HashMap<&str, &str> = local
        .iter()
        .map(|(stem, h)| (h.as_str(), stem.as_str()))
        .collect();
    let latest_hash = |m: &CatalogMod| -> Option<String> {
        let hot = hot_file_ids.and_then(|map| map.get(&m.id).map(String::as_str));
        m.selected_file_with_hot(hot)
            .map(|f| f.hash.trim().to_lowercase())
            .filter(|h| !h.is_empty())
    };
    match resolved {
        Some(resolved) => {
            let by_id: HashMap<&str, &CatalogMod> =
                all.iter().map(|m| (m.id.as_str(), m)).collect();
            for (local_hash, mod_id) in resolved {
                let Some(m) = by_id.get(mod_id.as_str()) else {
                    continue;
                };
                let latest = latest_hash(m);
                let needs_update = match &latest {
                    Some(l) => l != local_hash.as_str(),
                    None => false,
                };
                let stem = hash_to_stem
                    .get(local_hash.as_str())
                    .map(|s| (*s).to_string());
                let st = out.entry((*mod_id).clone()).or_insert(ModInstallState {
                    installed: true,
                    needs_update,
                    local_stem: stem,
                });
                if !needs_update {
                    st.needs_update = false;
                }
            }
        }
        None => {
            for m in all {
                let Some(latest) = latest_hash(m) else {
                    continue;
                };
                if let Some(stem) = hash_to_stem.get(latest.as_str()) {
                    out.insert(
                        m.id.clone(),
                        ModInstallState {
                            installed: true,
                            needs_update: false,
                            local_stem: Some((*stem).to_string()),
                        },
                    );
                }
            }
        }
    }
    out
}

pub fn epoch_label(ts: i64) -> String {
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}


mod download;
pub use download::*;
#[cfg(test)]
use download::{
    fetch_image_bytes_cached_in, trim_thumb_cache_dir, write_response_body_to_temp,
    BodyCopyOutcome,
};

#[cfg(test)]
mod tests;
