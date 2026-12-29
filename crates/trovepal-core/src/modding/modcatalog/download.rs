use super::*;

/// 下载远程缩略图字节（应用层负责解码/降采样/缓存）。
pub fn fetch_image_bytes(url: &str) -> Result<Vec<u8>, String> {
    let url = url.trim();
    if !url.starts_with("https://") {
        diag::debug(
            "catalog",
            format!("缩略图地址非法 url={}", diag::redact_url(url)),
        );
        return Err("图片地址必须是 https".to_string());
    }
    let client = http();
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .map_err(|e| {
            diag::debug(
                "catalog",
                format!(
                    "下载缩略图失败 url={} err={}",
                    diag::redact_url(url),
                    diag::redact_text(&e.to_string())
                ),
            );
            format!("下载缩略图失败: {e}")
        })?;
    if !resp.status().is_success() {
        diag::debug(
            "catalog",
            format!(
                "下载缩略图失败 url={} status={}",
                diag::redact_url(url),
                resp.status().as_u16()
            ),
        );
        return Err(format!("下载缩略图失败: HTTP {}", resp.status().as_u16()));
    }
    let bytes = resp.bytes().map_err(|e| {
        diag::debug(
            "catalog",
            format!(
                "读取缩略图失败 url={} err={}",
                diag::redact_url(url),
                diag::redact_text(&e.to_string())
            ),
        );
        format!("读取缩略图失败: {e}")
    })?;
    if bytes.len() > MAX_IMAGE_BYTES {
        diag::debug(
            "catalog",
            format!(
                "缩略图过大 url={} bytes={} limit={MAX_IMAGE_BYTES}",
                diag::redact_url(url),
                bytes.len()
            ),
        );
        return Err("缩略图过大".to_string());
    }
    Ok(bytes.to_vec())
}

const MAX_THUMB_CACHE_BYTES: u64 = 24 * 1024 * 1024;
const THUMB_CACHE_TARGET_BYTES: u64 = 18 * 1024 * 1024;
const STALE_THUMB_TMP_AGE: Duration = Duration::from_secs(60);

fn thumb_cache_dir() -> Result<PathBuf, String> {
    appdata::ensure()
        .map(|d| d.join("cache").join("catalog-thumbs"))
        .map_err(|e| format!("定位缩略图缓存失败: {e}"))
}

/// 带上限的远程缩略图磁盘缓存（仅存已校验 HTTPS 图片，总体积控制在 24 MB 内）。
pub fn fetch_image_bytes_cached(url: &str) -> Result<Vec<u8>, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        diag::debug(
            "catalog",
            format!("缩略图地址非法 url={}", diag::redact_url(trimmed)),
        );
        return Err("图片地址必须是 https".to_string());
    }
    let Ok(dir) = thumb_cache_dir() else {
        return fetch_image_bytes(trimmed);
    };
    fetch_image_bytes_cached_in(&dir, trimmed, fetch_image_bytes)
}

pub(super) fn fetch_image_bytes_cached_in(
    dir: &Path,
    url: &str,
    fetch: impl FnOnce(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        diag::debug(
            "catalog",
            format!("缩略图地址非法 url={}", diag::redact_url(trimmed)),
        );
        return Err("图片地址必须是 https".to_string());
    }
    let key = format!("{}.bin", hex::encode(Md5::digest(trimmed.as_bytes())));
    let path = dir.join(&key);
    if let Ok(md) = path.metadata() {
        if md.is_file() && md.len() > 0 && md.len() <= MAX_IMAGE_BYTES as u64 {
            if let Ok(bytes) = std::fs::read(&path) {
                if !bytes.is_empty() && bytes.len() <= MAX_IMAGE_BYTES {
                    return Ok(bytes);
                }
            }
        }
    }
    let bytes = fetch(trimmed)?;
    if !bytes.is_empty() && bytes.len() <= MAX_IMAGE_BYTES && std::fs::create_dir_all(dir).is_ok() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{key}.{}.{id}.tmp", std::process::id()));
        if let Ok(mut file) = std::fs::File::create_new(&tmp) {
            let wrote = file.write_all(&bytes);
            drop(file);
            if wrote.is_ok() && std::fs::rename(&tmp, &path).is_ok() {
                static WRITES: AtomicUsize = AtomicUsize::new(0);
                if WRITES.fetch_add(1, Ordering::Relaxed) % 16 == 0 {
                    trim_thumb_cache_dir(dir, MAX_THUMB_CACHE_BYTES, THUMB_CACHE_TARGET_BYTES);
                }
            } else {
                let _ = std::fs::remove_file(tmp);
            }
        }
    }
    Ok(bytes)
}

pub(super) fn trim_thumb_cache_dir(dir: &Path, max_bytes: u64, target_bytes: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, SystemTime)> = Vec::new();
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str());
        let Ok(md) = entry.metadata() else {
            continue;
        };
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("tmp")) {
            if md
                .modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age >= STALE_THUMB_TMP_AGE)
            {
                let _ = std::fs::remove_file(&path);
            }
        } else if ext.is_some_and(|e| e.eq_ignore_ascii_case("bin")) {
            let len = md.len();
            total = total.saturating_add(len);
            files.push((path, len, md.modified().unwrap_or(UNIX_EPOCH)));
        }
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    for (path, len, _) in files {
        if total <= target_bytes {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// 下载一个模组文件到应用数据目录的 `downloads` 下，返回临时路径。
/// 调用方（Service）负责导入后删除。
pub fn download_to_temp(mod_id: &str, file: &CatalogFile) -> Result<PathBuf, String> {
    let control = CatalogDownloadControl::new();
    let path = download_to_temp_cancellable(mod_id, file, &control)?
        .ok_or_else(|| "下载已取消".to_string())?;
    control.finish();
    Ok(path)
}

#[derive(Debug)]
pub(super) enum BodyCopyOutcome {
    Complete(u64),
    Cancelled(u64),
}

#[derive(Debug)]
enum BodyCopyFailureKind {
    Create(std::io::Error),
    Read(std::io::Error),
    Write(std::io::Error),
    Flush(std::io::Error),
    Empty,
    TooLarge,
}

#[derive(Debug)]
pub(super) struct BodyCopyFailure {
    kind: BodyCopyFailureKind,
    pub(super) written: u64,
}

impl BodyCopyFailure {
    fn log_reason(&self, path: &Path) -> String {
        match &self.kind {
            BodyCopyFailureKind::Create(e) => {
                format!("创建文件失败 path={} err={e}", path.display())
            }
            BodyCopyFailureKind::Read(e) => format!("读取下载响应失败: {e}"),
            BodyCopyFailureKind::Write(e) => {
                format!("写入文件失败 path={} err={e}", path.display())
            }
            BodyCopyFailureKind::Flush(e) => {
                format!("刷新下载文件失败 path={} err={e}", path.display())
            }
            BodyCopyFailureKind::Empty => "下载内容为空".to_string(),
            BodyCopyFailureKind::TooLarge => {
                format!("写入字节超过上限 limit={MAX_MOD_BYTES}")
            }
        }
    }

    pub(super) fn user_message(&self) -> String {
        match &self.kind {
            BodyCopyFailureKind::Create(e)
            | BodyCopyFailureKind::Write(e)
            | BodyCopyFailureKind::Flush(e) => format!("写入下载文件失败: {e}"),
            BodyCopyFailureKind::Read(e) => format!("读取下载文件失败: {e}"),
            BodyCopyFailureKind::Empty => "下载内容为空".to_string(),
            BodyCopyFailureKind::TooLarge => "模组文件过大".to_string(),
        }
    }
}

pub(super) fn write_response_body_to_temp<R: Read>(
    mut reader: R,
    path: &Path,
    control: &CatalogDownloadControl,
    total_bytes: Option<u64>,
    on_progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
) -> Result<BodyCopyOutcome, BodyCopyFailure> {
    if control.is_cancelled() {
        return Ok(BodyCopyOutcome::Cancelled(0));
    }
    let mut out = std::fs::File::create(path).map_err(|e| BodyCopyFailure {
        kind: BodyCopyFailureKind::Create(e),
        written: 0,
    })?;
    let result = copy_response_body(&mut reader, &mut out, control, total_bytes, on_progress);
    drop(out);
    if !matches!(&result, Ok(BodyCopyOutcome::Complete(_))) {
        let _ = std::fs::remove_file(path);
    }
    result
}

fn copy_response_body<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    control: &CatalogDownloadControl,
    total_bytes: Option<u64>,
    on_progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
) -> Result<BodyCopyOutcome, BodyCopyFailure> {
    let mut buffer = [0u8; 64 * 1024];
    let mut written = 0u64;
    if let Some(cb) = on_progress {
        cb(0, total_bytes);
    }
    loop {
        if control.is_cancelled() {
            return Ok(BodyCopyOutcome::Cancelled(written));
        }
        let read = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) => {
                return Err(BodyCopyFailure {
                    kind: BodyCopyFailureKind::Read(e),
                    written,
                });
            }
        };
        if let Err(e) = writer.write_all(&buffer[..read]) {
            return Err(BodyCopyFailure {
                kind: BodyCopyFailureKind::Write(e),
                written,
            });
        }
        written += read as u64;
        if let Some(cb) = on_progress {
            cb(written, total_bytes);
        }
        if written > MAX_MOD_BYTES {
            return Err(BodyCopyFailure {
                kind: BodyCopyFailureKind::TooLarge,
                written,
            });
        }
    }
    if control.is_cancelled() {
        return Ok(BodyCopyOutcome::Cancelled(written));
    }
    if let Err(e) = writer.flush() {
        return Err(BodyCopyFailure {
            kind: BodyCopyFailureKind::Flush(e),
            written,
        });
    }
    if written == 0 {
        return Err(BodyCopyFailure {
            kind: BodyCopyFailureKind::Empty,
            written,
        });
    }
    Ok(BodyCopyOutcome::Complete(written))
}

/// 下载可在响应体传输期间取消。取消会删除未完成的临时文件并返回 `Ok(None)`。
pub fn download_to_temp_cancellable(
    mod_id: &str,
    file: &CatalogFile,
    control: &CatalogDownloadControl,
) -> Result<Option<PathBuf>, String> {
    download_to_temp_with_progress(mod_id, file, control, None)
}

/// 带字节进度回调的模组下载（回调参数为 `已下载字节, 总字节`）。
pub fn download_to_temp_with_progress(
    mod_id: &str,
    file: &CatalogFile,
    control: &CatalogDownloadControl,
    on_progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
) -> Result<Option<PathBuf>, String> {
    if control.is_cancelled() {
        return Ok(None);
    }
    let mod_id = mod_id.trim();
    let file_id = file.file_id.trim();
    let format = file.format.trim().to_ascii_lowercase();
    // 各失败出口统一带下载上下文，调用方仍收到原有错误文案。
    let log_failure = |reason: &str,
                       status: Option<u16>,
                       content_type: &str,
                       body: &str,
                       written: u64| {
        diag::error("mod-download", format!(
            "下载模组失败 mod_id={mod_id} file_id={file_id} format={format} status={} content_type={content_type} body={} written={written} err={reason}",
            status.map_or_else(|| "-".to_string(), |s| s.to_string()),
            diag::snippet(body, 300)
        ));
    };
    if mod_id.is_empty() || !mod_id.chars().all(|c| c.is_ascii_digit()) {
        log_failure("模组 ID 非法", None, "-", "", 0);
        return Err(crate::i18n::t("catalog.errInvalidModId"));
    }
    if file_id.is_empty() || !file_id.chars().all(|c| c.is_ascii_digit()) {
        log_failure("模组文件 ID 非法", None, "-", "", 0);
        return Err(crate::i18n::t("catalog.errInvalidFileId"));
    }
    if format != "zip" && format != "tmod" {
        log_failure("不支持的模组格式", None, "-", "", 0);
        return Err(crate::i18n::t("catalog.formatUnsupported"));
    }

    let client = http();
    let resp = client
        .post(DOWNLOAD_INIT)
        .timeout(Duration::from_secs(300))
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(format!(
            "ModID={mod_id}&FileID={file_id}&DownloadFile=Download"
        ))
        .send()
        .map_err(|e| {
            log_failure(&diag::redact_text(&e.to_string()), None, "-", "", 0);
            crate::i18n::tf("catalog.errDownloadFailedWith", &[e.to_string()])
        })?;
    if control.is_cancelled() {
        return Ok(None);
    }
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("-")
        .to_string();
    if !resp.status().is_success() {
        let mut body = Vec::new();
        let _ = resp.take(1024).read_to_end(&mut body);
        log_failure(
            "HTTP 非成功状态",
            Some(status),
            &content_type,
            &String::from_utf8_lossy(&body),
            0,
        );
        return Err(crate::i18n::tf("catalog.errHttpStatus", &[status.to_string()]));
    }
    if content_type.to_ascii_lowercase().starts_with("text/html") {
        let mut body = Vec::new();
        let _ = resp.take(1024).read_to_end(&mut body);
        log_failure(
            "服务器返回网页",
            Some(status),
            &content_type,
            &String::from_utf8_lossy(&body),
            0,
        );
        return Err(crate::i18n::t("catalog.errHtmlResponse"));
    }
    let total_bytes = resp.content_length();
    if let Some(len) = total_bytes {
        if len > MAX_MOD_BYTES {
            log_failure(
                &format!("响应长度超过上限 length={len} limit={MAX_MOD_BYTES}"),
                Some(status),
                &content_type,
                "",
                0,
            );
            return Err(crate::i18n::t("catalog.errFileTooLarge"));
        }
    }

    let dir = appdata::ensure()
        .map_err(|e| {
            log_failure(
                &format!("定位下载目录失败: {e}"),
                Some(status),
                &content_type,
                "",
                0,
            );
            crate::i18n::tf("catalog.errCreateDownloadDir", &[e.to_string()])
        })?
        .join("downloads");
    std::fs::create_dir_all(&dir).map_err(|e| {
        log_failure(
            &format!("创建目录失败 path={} err={e}", dir.display()),
            Some(status),
            &content_type,
            "",
            0,
        );
        crate::i18n::tf("catalog.errCreateDownloadDir", &[e.to_string()])
    })?;
    let path = dir.join(format!("trovesaurus-{mod_id}-{file_id}.{format}"));
    let limited = resp.take(MAX_MOD_BYTES + 1);
    match write_response_body_to_temp(limited, &path, control, total_bytes, on_progress) {
        Ok(BodyCopyOutcome::Complete(_written)) => Ok(Some(path)),
        Ok(BodyCopyOutcome::Cancelled(written)) => {
            diag::info(
                "mod-download",
                format!("用户取消下载 mod_id={mod_id} file_id={file_id} written={written}"),
            );
            Ok(None)
        }
        Err(failure) => {
            log_failure(
                &failure.log_reason(&path),
                Some(status),
                &content_type,
                "",
                failure.written,
            );
            Err(failure.user_message())
        }
    }
}

/// 暂存 `.zip` 模组的数据目录：复用已有的 `%LOCALAPPDATA%\TrovePalTools\downloads`。
pub fn zip_downloads_dir() -> PathBuf {
    appdata::dir().join("downloads")
}

fn sanitize_zip_stem(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_control() || matches!(ch, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
            out.push('_');
        } else {
            out.push(ch);
        }
        if out.chars().count() >= 60 {
            break;
        }
    }
    let trimmed = out.trim_matches([' ', '.', '_']);
    if trimmed.is_empty() {
        "mod".to_string()
    } else {
        trimmed.to_string()
    }
}

/// 生成可解析 `mod_id` 的暂存 zip 文件路径：`<安全名称>__<mod_id>__<file_id>.zip`。
pub fn zip_download_path(mod_id: &str, name: &str, file: &CatalogFile) -> PathBuf {
    let safe = sanitize_zip_stem(name);
    let mid = mod_id.trim();
    let fid = file.file_id.trim();
    zip_downloads_dir().join(format!("{safe}__{mid}__{fid}.zip"))
}

fn parse_mod_id_from_zip_name(file_name: &str) -> Option<String> {
    let stem = file_name.strip_suffix(".zip")?;
    let mut parts = stem.rsplitn(3, "__");
    let file_id = parts.next()?;
    let mod_id = parts.next()?;
    let _name = parts.next()?;
    if mod_id.is_empty()
        || !mod_id.chars().all(|c| c.is_ascii_digit())
        || file_id.is_empty()
        || !file_id.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some(mod_id.to_string())
}

/// 扫描暂存目录，返回 `mod_id -> zip 路径` 映射。
pub fn list_saved_zips() -> HashMap<String, PathBuf> {
    let mut out = HashMap::new();
    let Ok(entries) = std::fs::read_dir(zip_downloads_dir()) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(mod_id) = parse_mod_id_from_zip_name(name) {
            out.insert(mod_id, path);
        }
    }
    out
}

/// 下载 `.zip` 模组并暂存到应用数据目录（不尝试自动导入游戏目录）。
pub fn save_zip_to_data_dir_with_progress(
    mod_id: &str,
    name: &str,
    file: &CatalogFile,
    control: &CatalogDownloadControl,
    on_progress: Option<&(dyn Fn(u64, Option<u64>) + Send + Sync)>,
) -> Result<Option<PathBuf>, String> {
    let Some(tmp) = download_to_temp_with_progress(mod_id, file, control, on_progress)? else {
        return Ok(None);
    };
    let dir = zip_downloads_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        let _ = std::fs::remove_file(&tmp);
        return Err(crate::i18n::tf("catalog.errCreateZipDir", &[e.to_string()]));
    }
    let dest = zip_download_path(mod_id, name, file);
    // 同一模组已有旧暂存 zip 时先清理，避免目录堆积重复版本
    if let Some(prev) = list_saved_zips().get(mod_id.trim()) {
        if prev != &dest {
            let _ = std::fs::remove_file(prev);
        }
    }
    if std::fs::rename(&tmp, &dest).is_err() {
        if let Err(e) = std::fs::copy(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(crate::i18n::tf("catalog.errSaveZip", &[e.to_string()]));
        }
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(Some(dest))
}

/// 安全删除暂存目录内的 `.zip` 文件。
pub fn delete_saved_zip(path: &Path) -> Result<(), String> {
    let dir = zip_downloads_dir();
    let Some(parent) = path.parent() else {
        return Err(crate::i18n::t("catalog.errInvalidPath"));
    };
    if !appdata::same_path(parent, &dir) {
        return Err(crate::i18n::t("catalog.errZipDirOnly"));
    }
    if !path.exists() {
        return Ok(());
    }
    std::fs::remove_file(path)
        .map_err(|e| crate::i18n::tf("catalog.errDeleteFile", &[e.to_string()]))
}

