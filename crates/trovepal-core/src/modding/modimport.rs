//! 模组导入:单个 `.tmod` / `.cfg`,或包含它们的压缩包(zip / tar 家族 / 7z)。
//!
//! 支持 zip、RAR、7z、tar、gzip、bzip2、xz、zstd 压缩的 tar。
//!
//! RAR 解码使用只读的 `unrar-rs`。UnRAR 使用声明见仓库
//! `docs/third-party-notices.md`；本模块仅读取归档，不创建或修改 RAR 文件。
//!
//! UnRAR source code may be used in any software to handle RAR archives without
//! limitations free of charge, but cannot be used to develop RAR (WinRAR)
//! compatible archiver and to re-create RAR compression algorithm, which is
//! proprietary. Distribution of modified UnRAR source code in separate form or as
//! a part of other software is permitted, provided that full text of this paragraph,
//! starting from “UnRAR source code” words, is included in license, or in
//! documentation if license is not available, and in source code comments of
//! resulting package.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use encoding_rs::GB18030;

use crate::diag;
use crate::game;
use crate::i18n;
use crate::tmod;

/// 单个 `.tmod` 大小上限
const MAX_TMOD_BYTES: u64 = 512 << 20;
/// 单个 `.cfg` 导入上限
const MAX_CFG_IMPORT_BYTES: u64 = 64 << 20;
/// 单个压缩包内可导入文件数量上限
const MAX_ARCHIVE_FILES: usize = 400;
/// 单个压缩包内解压总量上限
const MAX_ARCHIVE_BYTES: u64 = 1 << 30;
/// 内部标题落盘为文件名时的字符数上限
const MAX_MOD_TITLE_FILENAME_LEN: usize = 200;

/// 一次导入的汇总:压缩包逐项导入,单项失败不中断
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TmodImportResult {
    pub imported: Vec<String>,
    pub cfg_imported: Vec<String>,
    /// 覆盖同名旧配置前被自动备份的配置(可在模组配置编辑器里恢复)
    pub cfg_backed_up: Vec<String>,
    pub failed: Vec<String>,
    pub errors: Vec<String>,
}

struct Candidate {
    kind: &'static str, // tmod | cfg
    name: String,
    data: Vec<u8>,
}

/// 本批模组「原始候选 base → 最终落盘 base」映射(键小写,大小写不敏感)。
/// 压缩包内 cfg 常沿用模组旧文件名,而模组会按内部标题改名,导入 cfg 时按此跟随。
#[derive(Default)]
struct RenameMap(HashMap<String, String>);

impl RenameMap {
    fn add(&mut self, orig_base: &str, final_base: &str) {
        if orig_base.is_empty() || final_base.is_empty() {
            return;
        }
        self.0
            .entry(orig_base.to_lowercase())
            .or_insert_with(|| final_base.to_string());
    }

    fn lookup(&self, base: &str) -> Option<&str> {
        self.0
            .get(&base.to_lowercase())
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
    }
}

fn candidate_kind(name: &str) -> Option<&'static str> {
    let lower = name.to_lowercase();
    if lower.ends_with(".tmod") {
        Some("tmod")
    } else if lower.ends_with(".cfg") {
        Some("cfg")
    } else {
        None
    }
}

/// 归一化压缩包条目名:未置 UTF-8 标志的 zip 中文文件名按 GBK 本地编码存字节,
/// 直接按 UTF-8 解会得到替换符;合法 UTF-8 原样保留,否则按 GB18030(兼容 GBK)
/// 解码并做「解码→再编码」往返校验,避免误判。
fn normalize_entry_name(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    let (decoded, _, had_errors) = GB18030.decode(raw);
    if !had_errors && !decoded.contains('\u{FFFD}') {
        let (back, _, _) = GB18030.encode(&decoded);
        if back.as_ref() == raw {
            return decoded.to_string();
        }
    }
    String::from_utf8_lossy(raw).to_string()
}

fn base_name(p: &str) -> String {
    p.replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_string()
}

/// 从拖入/选中的路径收集待导入文件:
/// 单 `.tmod`/`.cfg` 直接读取;压缩包读取其中全部 `.tmod`/`.cfg`。
fn collect_candidates(src_path: &Path) -> Result<Vec<Candidate>, String> {
    let source_format = src_path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(candidate_kind)
        .or_else(|| archive_kind(src_path))
        .unwrap_or("unknown");
    let st = std::fs::metadata(src_path).map_err(|e| {
        diag::warn(
            "import",
            format!(
                "读取导入源失败 source={} format={source_format} err={e}",
                src_path.display()
            ),
        );
        format!("{}: {e}", i18n::t("err.readDropFile"))
    })?;
    if st.is_dir() {
        diag::warn(
            "import",
            format!(
                "不支持导入目录 source={} format=dir err=目录不能直接导入",
                src_path.display()
            ),
        );
        return Err(i18n::t("err.dropFolder"));
    }
    let file_name = src_path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    if let Some(kind) = candidate_kind(&file_name) {
        let limit = if kind == "cfg" {
            MAX_CFG_IMPORT_BYTES
        } else {
            MAX_TMOD_BYTES
        };
        if st.len() > limit {
            diag::warn(
                "import",
                format!(
                    "导入文件过大 source={} format={kind} bytes={} limit={limit} err=超过大小上限",
                    src_path.display(),
                    st.len()
                ),
            );
            return Err(i18n::t("err.modTooLarge"));
        }
        let data = std::fs::read(src_path).map_err(|e| {
            diag::warn(
                "import",
                format!(
                    "读取导入文件失败 source={} format={kind} err={e}",
                    src_path.display()
                ),
            );
            format!("{}: {e}", i18n::t("err.readDropFile"))
        })?;
        return Ok(vec![Candidate {
            kind,
            name: file_name,
            data,
        }]);
    }
    collect_archive_candidates(src_path)
}

fn archive_kind(path: &Path) -> Option<&'static str> {
    let n = path
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if n.ends_with(".zip") {
        return Some("zip");
    }
    if n.ends_with(".7z") {
        return Some("7z");
    }
    if n.ends_with(".rar") {
        return Some("rar");
    }
    if n.ends_with(".tar") {
        return Some("tar");
    }
    if n.ends_with(".tar.gz") || n.ends_with(".tgz") {
        return Some("tar.gz");
    }
    if n.ends_with(".tar.bz2") || n.ends_with(".tbz2") {
        return Some("tar.bz2");
    }
    if n.ends_with(".tar.xz") || n.ends_with(".txz") {
        return Some("tar.xz");
    }
    if n.ends_with(".tar.zst") || n.ends_with(".tzst") {
        return Some("tar.zst");
    }
    None
}

fn collect_archive_candidates(src_path: &Path) -> Result<Vec<Candidate>, String> {
    let kind = archive_kind(src_path).ok_or_else(|| {
        let format = src_path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");
        diag::warn(
            "import",
            format!(
                "不支持的压缩格式 source={} format={format} err=格式不支持",
                src_path.display()
            ),
        );
        i18n::t("err.importUnsupported")
    })?;
    let mut out: Vec<Candidate> = Vec::new();
    let mut total: u64 = 0;

    let mut push = |name_raw: &[u8],
                    read: &mut dyn FnMut() -> Result<Vec<u8>, String>|
     -> Result<(), String> {
        let name = base_name(&normalize_entry_name(name_raw));
        // 条目名可能是 GBK 等本地编码字节,先解码成合法 UTF-8 再取 base
        let kind = match candidate_kind(&name) {
            Some(k) => k,
            None => return Ok(()),
        };
        if out.len() >= MAX_ARCHIVE_FILES {
            return Err(i18n::tf(
                "err.zipTooManyTmods",
                &[MAX_ARCHIVE_FILES.to_string()],
            ));
        }
        let limit = if kind == "cfg" {
            MAX_CFG_IMPORT_BYTES
        } else {
            MAX_TMOD_BYTES
        };
        let data = read()?;
        if data.len() as u64 > limit {
            return Err(i18n::t("err.modTooLarge"));
        }
        total += data.len() as u64;
        if total > MAX_ARCHIVE_BYTES {
            return Err(i18n::t("err.modTooLarge"));
        }
        out.push(Candidate { kind, name, data });
        Ok(())
    };

    // 压缩包失败在当前入口记一次，避免逐条导入时重复刷屏。
    match kind {
        "rar" => extract_rar(src_path, &mut push).map_err(|e| {
            diag::warn(
                "import",
                format!(
                    "读取 RAR 压缩包失败 source={} format={kind} err={e}",
                    src_path.display()
                ),
            );
            e
        })?,
        "zip" => {
            let f = std::fs::File::open(src_path).map_err(|e| {
                diag::warn(
                    "import",
                    format!(
                        "打开压缩包失败 source={} format={kind} err={e}",
                        src_path.display()
                    ),
                );
                e.to_string()
            })?;
            let mut zr = zip::ZipArchive::new(f).map_err(|e| {
                diag::warn(
                    "import",
                    format!(
                        "解析压缩包失败 source={} format={kind} err={e}",
                        src_path.display()
                    ),
                );
                format!("{}: {e}", i18n::t("err.zipInvalid"))
            })?;
            for i in 0..zr.len() {
                let raw_name = {
                    let entry = match zr.by_index_raw(i) {
                        Ok(e) => e,
                        Err(e) => {
                            diag::warn(
                                "import",
                                format!(
                                    "读取压缩包条目失败 source={} format={kind} index={i} err={e}",
                                    src_path.display()
                                ),
                            );
                            return Err(format!("{}: {e}", i18n::t("err.zipInvalid")));
                        }
                    };
                    entry.name_raw().to_vec()
                };
                if base_name(&normalize_entry_name(&raw_name)).ends_with('/') {
                    continue;
                }
                push(&raw_name, &mut || {
                    let mut entry = zr
                        .by_index(i)
                        .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
                    if entry.is_dir() {
                        return Ok(Vec::new());
                    }
                    let mut buf = Vec::new();
                    entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
                    Ok(buf)
                })
                .map_err(|e| {
                    diag::warn(
                        "import",
                        format!(
                            "收集压缩包条目失败 source={} format={kind} index={i} err={e}",
                            src_path.display()
                        ),
                    );
                    e
                })?;
            }
        }
        "7z" => {
            extract_7z(src_path, &mut push).map_err(|e| {
                diag::warn(
                    "import",
                    format!(
                        "收集压缩包失败 source={} format={kind} err={e}",
                        src_path.display()
                    ),
                );
                e
            })?;
        }
        _ => {
            extract_tar(src_path, kind, &mut push).map_err(|e| {
                diag::warn(
                    "import",
                    format!(
                        "收集压缩包失败 source={} format={kind} err={e}",
                        src_path.display()
                    ),
                );
                e
            })?;
        }
    }

    if out.is_empty() {
        diag::warn(
            "import",
            format!(
                "压缩包无可导入文件 source={} format={kind} err=未找到 tmod 或 cfg",
                src_path.display()
            ),
        );
        return Err(i18n::t("err.archiveNoUsable"));
    }
    Ok(out)
}

#[cfg(not(target_os = "android"))]
fn extract_7z(
    src_path: &Path,
    push: &mut dyn FnMut(&[u8], &mut dyn FnMut() -> Result<Vec<u8>, String>) -> Result<(), String>,
) -> Result<(), String> {
    use sevenz_rust::{Password, SevenZReader};
    let mut reader = SevenZReader::open(src_path, Password::empty())
        .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
    let mut collected: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    reader
        .for_each_entries(|entry, rd| {
            if entry.is_directory() {
                return Ok(true);
            }
            let name = entry.name().as_bytes().to_vec();
            if candidate_kind(&base_name(&normalize_entry_name(&name))).is_none() {
                return Ok(true);
            }
            let mut buf = Vec::new();
            if let Err(e) = rd.read_to_end(&mut buf) {
                return Err(sevenz_rust::Error::other(e.to_string()));
            }
            collected.push((name, buf));
            Ok(true)
        })
        .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
    for (name, data) in collected {
        let mut data = Some(data);
        push(&name, &mut || Ok(data.take().unwrap_or_default()))?;
    }
    Ok(())
}

#[cfg(target_os = "android")]
fn extract_7z(
    _src_path: &Path,
    _push: &mut dyn FnMut(&[u8], &mut dyn FnMut() -> Result<Vec<u8>, String>) -> Result<(), String>,
) -> Result<(), String> {
    Err("7z archive extraction is not supported on Android".to_string())
}

fn extract_rar(
    src_path: &Path,
    push: &mut dyn FnMut(&[u8], &mut dyn FnMut() -> Result<Vec<u8>, String>) -> Result<(), String>,
) -> Result<(), String> {
    use unrar_rs::RarArchive;

    let file = std::fs::File::open(src_path).map_err(|e| e.to_string())?;
    let mut archive =
        RarArchive::open(file).map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().as_bytes().to_vec();
        let base = base_name(&normalize_entry_name(&name));
        let Some(kind) = candidate_kind(&base) else {
            continue;
        };
        let limit = if kind == "cfg" {
            MAX_CFG_IMPORT_BYTES
        } else {
            MAX_TMOD_BYTES
        };
        let remaining = MAX_ARCHIVE_BYTES.saturating_sub(total);
        let max_bytes = limit.min(remaining);
        if entry.size().is_some_and(|size| size > max_bytes) {
            return Err(i18n::t("err.modTooLarge"));
        }
        let capacity = entry
            .size()
            .unwrap_or(0)
            .min(max_bytes)
            .min(16 * 1024 * 1024) as usize;
        let mut bounded = BoundedArchiveBuffer {
            data: Vec::with_capacity(capacity),
            limit: max_bytes,
        };
        entry
            .copy_to(&mut bounded)
            .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
        total += bounded.data.len() as u64;
        let mut data = Some(bounded.data);
        push(&name, &mut || Ok(data.take().unwrap_or_default()))?;
    }
    Ok(())
}

struct BoundedArchiveBuffer {
    data: Vec<u8>,
    limit: u64,
}

impl std::io::Write for BoundedArchiveBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.data.len() as u64 + bytes.len() as u64 > self.limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "archive member exceeds import size limit",
            ));
        }
        self.data.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn extract_tar(
    src_path: &Path,
    kind: &str,
    push: &mut dyn FnMut(&[u8], &mut dyn FnMut() -> Result<Vec<u8>, String>) -> Result<(), String>,
) -> Result<(), String> {
    let f = std::fs::File::open(src_path).map_err(|e| e.to_string())?;
    let mut collected: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();

    let collect_from =
        |rd: &mut dyn Read, collected: &mut Vec<(Vec<u8>, Vec<u8>)>| -> Result<(), String> {
            let mut ar = tar::Archive::new(rd);
            let entries = ar
                .entries()
                .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
            for ent in entries {
                let mut ent = match ent {
                    Ok(e) => e,
                    Err(e) => return Err(format!("{}: {e}", i18n::t("err.zipInvalid"))),
                };
                if ent.header().entry_type().is_dir() {
                    continue;
                }
                let name = ent.path_bytes().to_vec();
                if candidate_kind(&base_name(&normalize_entry_name(&name))).is_none() {
                    continue;
                }
                let mut buf = Vec::new();
                ent.read_to_end(&mut buf).map_err(|e| e.to_string())?;
                collected.push((name, buf));
            }
            Ok(())
        };

    match kind {
        "tar.gz" => {
            let gz = flate2::read::GzDecoder::new(f);
            let mut gz = gz;
            collect_from(&mut gz, &mut collected)?;
        }
        "tar.bz2" => {
            let mut bz = bzip2::read::MultiBzDecoder::new(f);
            collect_from(&mut bz, &mut collected)?;
        }
        "tar.xz" => {
            let mut xz = xz2::read::XzDecoder::new(f);
            collect_from(&mut xz, &mut collected)?;
        }
        "tar.zst" => {
            let mut zst = zstd::stream::read::Decoder::new(f)
                .map_err(|e| format!("{}: {e}", i18n::t("err.zipInvalid")))?;
            collect_from(&mut zst, &mut collected)?;
        }
        _ => {
            let mut f = f;
            collect_from(&mut f, &mut collected)?;
        }
    }

    for (name, data) in collected {
        let mut data = Some(data);
        push(&name, &mut || Ok(data.take().unwrap_or_default()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn tar_fixture() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(6);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "folder/settings.cfg", &b"abc=1\n"[..])
            .unwrap();
        builder.into_inner().unwrap()
    }

    fn import_tar_fixture(extension: &str, bytes: Vec<u8>) {
        let path = std::env::temp_dir().join(format!(
            "trovepal-import-{}-{}.{}",
            std::process::id(),
            crate::util::nonce32(),
            extension
        ));
        std::fs::write(&path, bytes).unwrap();
        let result = collect_archive_candidates(&path).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].name, "settings.cfg");
        assert_eq!(result[0].data, b"abc=1\n");
        std::fs::remove_file(path).unwrap();
    }

    fn compress_bzip2(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn compress_xz(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = xz2::write::XzEncoder::new(Vec::new(), 6);
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn imports_bzip2_tar_aliases() {
        let tar = tar_fixture();
        import_tar_fixture("tar.bz2", compress_bzip2(&tar));
        import_tar_fixture("tbz2", compress_bzip2(&tar));
    }

    #[test]
    fn imports_xz_tar_aliases() {
        let tar = tar_fixture();
        import_tar_fixture("tar.xz", compress_xz(&tar));
        import_tar_fixture("txz", compress_xz(&tar));
    }

    #[test]
    fn imports_zstd_tar_aliases() {
        let tar = tar_fixture();
        let compressed = zstd::stream::encode_all(Cursor::new(tar), 0).unwrap();
        import_tar_fixture("tar.zst", compressed.clone());
        import_tar_fixture("tzst", compressed);
    }

    #[test]
    fn recognizes_rar_and_rejects_corrupt_input_without_panicking() {
        let path = std::env::temp_dir().join(format!(
            "trovepal-import-{}-{}.rar",
            std::process::id(),
            crate::util::nonce32()
        ));
        std::fs::write(&path, b"not a rar archive").unwrap();
        assert_eq!(archive_kind(&path), Some("rar"));
        assert!(collect_archive_candidates(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }
}

/// 逐个导入候选文件:先模组,再配置(配置可匹配本批刚导入的模组)
fn import_candidates(game_dir: &str, cands: Vec<Candidate>) -> TmodImportResult {
    let mut res = TmodImportResult::default();
    let mut renamed = RenameMap::default();
    for c in cands.iter().filter(|c| c.kind == "tmod") {
        match import_tmod_bytes(game_dir, &c.name, &c.data) {
            Err(e) => {
                diag::error(
                    "import",
                    format!("导入模组失败 game_dir={game_dir} file={} err={e}", c.name),
                );
                res.failed.push(c.name.clone());
                res.errors.push(e);
            }
            Ok(name) => {
                res.imported.push(name.clone());
                // 模组可能按内部标题改名:记录压缩包内原名 → 落盘名,供 cfg 跟随
                let orig = match c.name.rfind('.') {
                    Some(i) => c.name[..i].to_string(),
                    None => c.name.clone(),
                };
                renamed.add(&orig, &name);
            }
        }
    }
    for c in cands.iter().filter(|c| c.kind == "cfg") {
        match import_cfg_bytes(game_dir, &c.name, &c.data, &renamed) {
            Err(e) => {
                diag::error(
                    "import",
                    format!("导入配置失败 game_dir={game_dir} file={} err={e}", c.name),
                );
                res.failed.push(c.name.clone());
                res.errors.push(e);
            }
            Ok((name, backed_up)) => {
                res.cfg_imported.push(name.clone());
                if backed_up {
                    res.cfg_backed_up.push(name);
                }
            }
        }
    }
    res
}

/// 把 tmod 内部标题净化为 Windows 合法文件名:非法字符与控制字符替换为下划线,
/// 去掉首尾空格与点,限制长度;净化后为空返回空串(调用方保留压缩包内原文件名)。
fn sanitize_mod_title(title: &str) -> String {
    let mut s = String::with_capacity(title.len());
    let mut n = 0usize;
    for r in title.chars() {
        if n >= MAX_MOD_TITLE_FILENAME_LEN {
            break;
        }
        let ch = if (r as u32) < 0x20 || r == '\u{7f}' || "<>:\"/\\|?*".contains(r) {
            '_'
        } else {
            r
        };
        s.push(ch);
        n += 1;
    }
    s.trim_matches(|c| c == ' ' || c == '.').to_string()
}

/// 大小写不敏感地判断 mods 目录下是否已有 `file_name`
fn mod_file_exists(mods_dir: &Path, file_name: &str) -> bool {
    let entries = match std::fs::read_dir(mods_dir) {
        Ok(e) => e,
        Err(_) => return false,
    };
    entries.flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(file_name)
    })
}

/// 校验并写入 tmod 字节到 `game_dir\mods\<内部标题>.tmod`。
/// 解析头成功后按 `title` 属性净化为 Windows 合法文件名落盘(整合包内文件名常不可读
/// 或与标题不一致);标题为空/净化后为空时保留原文件名。
fn import_tmod_bytes(game_dir: &str, file_name: &str, data: &[u8]) -> Result<String, String> {
    let name = file_name.trim();
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
    {
        return Err(i18n::t("err.modNameInvalid"));
    }
    let lower = name.to_lowercase();
    if !lower.ends_with(".tmod") || name.len() <= 5 {
        return Err(i18n::t("err.modOnlyTmod"));
    }
    if data.is_empty() {
        return Err(i18n::t("err.modEmpty"));
    }
    if data.len() as u64 > MAX_TMOD_BYTES {
        return Err(i18n::t("err.modTooLarge"));
    }
    let header =
        tmod::parse_header(data).map_err(|e| format!("{}: {e}", i18n::t("err.modInvalid")))?;
    let mut final_base = sanitize_mod_title(
        header
            .properties
            .get(tmod::TITLE_KEY)
            .map(|s| s.as_str())
            .unwrap_or(""),
    );
    if final_base.is_empty() {
        final_base = name[..name.len() - 5].to_string();
    }
    let mods_dir = Path::new(game_dir).join("mods");
    std::fs::create_dir_all(&mods_dir).map_err(|e| e.to_string())?;
    let final_name = format!("{final_base}.tmod");
    if mod_file_exists(&mods_dir, &final_name) {
        return Err(i18n::tf("err.modExists", &[final_base]));
    }
    std::fs::write(mods_dir.join(&final_name), data).map_err(|e| e.to_string())?;
    Ok(final_base)
}

/// 在 `game_dir\mods` 下大小写不敏感查找 `<base>.tmod`,返回磁盘上的实际模组名
fn match_installed_mod(game_dir: &str, base: &str) -> Result<String, String> {
    let entries = match std::fs::read_dir(Path::new(game_dir).join("mods")) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(e) => return Err(e.to_string()),
    };
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            continue;
        }
        let n = ent.file_name().to_string_lossy().to_string();
        if !n.to_lowercase().ends_with(".tmod") {
            continue;
        }
        let cand = &n[..n.len() - 5];
        if cand.eq_ignore_ascii_case(base) {
            return Ok(cand.to_string());
        }
    }
    Ok(String::new())
}

/// 把配置写入 `%APPDATA%\Trove\ModCfgs`(目录不存在自动创建)。
/// 同名旧配置存在时:先按模组配置备份链备份(可在模组配置编辑器里恢复)再覆盖;
/// 备份失败则跳过该 cfg(不覆盖),返回 `Ok((落盘名, 是否备份了旧配置))`。
fn import_cfg_bytes(
    game_dir: &str,
    file_name: &str,
    data: &[u8],
    renamed: &RenameMap,
) -> Result<(String, bool), String> {
    let name = file_name.trim();
    if !name.to_lowercase().ends_with(".cfg") {
        return Err(i18n::t("err.importUnsupported"));
    }
    let base = &name[..name.len() - 4];
    if !crate::modconfig::valid_cfg_base_name(base) {
        return Err(i18n::t("err.modNameInvalid"));
    }
    if data.len() as u64 > MAX_CFG_IMPORT_BYTES {
        return Err(i18n::t("err.modTooLarge"));
    }
    let mut final_base = base.to_string();
    let installed = match_installed_mod(game_dir, base)?;
    if !installed.is_empty() {
        final_base = installed;
    } else if let Some(mapped) = renamed.lookup(base) {
        final_base = mapped.to_string();
    }
    let cfg_dir = game::mod_cfgs_dir().ok_or("无法定位 %APPDATA%\\Trove\\ModCfgs")?;
    std::fs::create_dir_all(&cfg_dir).map_err(|e| e.to_string())?;
    let target = cfg_dir.join(format!("{final_base}.cfg"));
    let mut backed_up = false;
    if target.exists() {
        // 同名旧配置:先入备份链再覆盖;备份失败 = 不覆盖(数据安全优先)
        let old = std::fs::read(&target).map_err(|e| format!("读取同名旧配置失败: {e}"))?;
        crate::modconfig::backup_content(&final_base, &old)
            .map_err(|e| format!("备份同名旧配置失败,未覆盖: {e}"))?;
        backed_up = true;
    }
    std::fs::write(&target, data).map_err(|e| e.to_string())?;
    Ok((final_base, backed_up))
}

/// 导入落到路径上的 `.tmod`/`.cfg` 或压缩包(系统文件拖放 / 文件选择框走这条)
pub fn import_path(game_dir: &str, src_path: &Path) -> Result<TmodImportResult, String> {
    let p: PathBuf = src_path.to_path_buf();
    let cands = collect_candidates(&p)?;
    Ok(import_candidates(game_dir, cands))
}
