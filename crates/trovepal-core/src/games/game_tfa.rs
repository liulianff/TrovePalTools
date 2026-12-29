//! `index.tfi` / `archiveN.tfa` 读写器(格式与 TroveWeb 后端 TfaPacker / TroveToolsAvalonia 一致):
//!
//! - `index.tfi`:逐条记录「LEB128 长度 + 文件名 + LEB128(分片号/偏移/大小/哈希)」直到 EOF
//! - `archiveN.tfa`:整档为单个 zlib 流,解压后是档内文件按名字典序的原始字节拼接
//!
//! 用途:
//! 1. 从已安装的语言包中取出 `font.binfab`,读 `$Font_OverrideName` 声明的字体路径。
//! 2. 完整解包/打包游戏或语言目录的 `index.tfi` + `archiveN.tfa`。

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;

use crate::tmod::trove_file_hash_value;

/// 默认单个 `archiveN.tfa` 未压缩体积上限（4 MB，与官方 Trove 分片大小一致）。
pub const DEFAULT_ARCHIVE_SIZE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct TfiEntry {
    pub name: String,
    pub archive_index: i64,
    pub offset: usize,
    pub size: usize,
    pub hash: u32,
}

/// TFA 解包汇总结果。
#[derive(Debug, Clone, Default)]
pub struct TfaUnpackSummary {
    pub files: usize,
    pub archives: usize,
    pub total_bytes: u64,
    pub hash_mismatches: usize,
    pub warnings: Vec<String>,
}

/// TFA 打包汇总结果。
#[derive(Debug, Clone, Default)]
pub struct TfaPackSummary {
    pub files: usize,
    pub ttf_copied: usize,
    pub archives: usize,
    pub uncompressed_bytes: u64,
    pub compressed_bytes: u64,
    pub warnings: Vec<String>,
}

/// 写入无符号 LEB128。
fn write_leb128(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut b = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            b |= 0x80;
        }
        out.push(b);
        if value == 0 {
            break;
        }
    }
}

/// 校验并拼接相对路径，拒绝绝对路径与 `..` 穿越。
fn safe_join(base: &Path, rel: &str) -> Result<PathBuf, String> {
    let cleaned = rel.replace('\\', "/");
    let cleaned = cleaned.trim_start_matches('/');
    if cleaned.is_empty() {
        return Err("路径为空".to_string());
    }
    let mut out = base.to_path_buf();
    for comp in Path::new(cleaned).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("非法相对路径: {rel}"));
            }
        }
    }
    Ok(out)
}

/// 解析 `index.tfi`;格式异常返回错误(调用方回退默认路径)。
pub fn read_tfi(lang_dir: &Path) -> Result<Vec<TfiEntry>, String> {
    let data = fs::read(lang_dir.join("index.tfi")).map_err(|e| e.to_string())?;
    let mut pos = 0usize;
    let leb = |pos: &mut usize| -> Option<u64> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            if *pos >= data.len() || shift > 63 {
                return None;
            }
            let b = data[*pos];
            *pos += 1;
            result |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
        }
    };

    let mut out = Vec::new();
    while pos < data.len() {
        let name_len = match leb(&mut pos) {
            Some(n) if n > 0 && n <= 4096 => n as usize,
            _ => return Err("index.tfi 记录越界".to_string()),
        };
        if pos + name_len > data.len() {
            return Err("index.tfi 记录越界".to_string());
        }
        let name = String::from_utf8_lossy(&data[pos..pos + name_len]).to_string();
        pos += name_len;
        let ai = leb(&mut pos).ok_or("index.tfi 记录不完整")? as i64;
        let off = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        let size = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        let hash = leb(&mut pos).ok_or("index.tfi 记录不完整")?;
        if ai < 0 {
            return Err("index.tfi 记录字段异常".to_string());
        }
        out.push(TfiEntry {
            name,
            archive_index: ai,
            offset: off as usize,
            size: size as usize,
            hash: hash as u32,
        });
    }
    if out.is_empty() {
        return Err("index.tfi 无记录".to_string());
    }
    Ok(out)
}

/// 解压单个 `archiveN.tfa`。返回 `(字节, 可选尾部警告)`。
fn decode_archive(path: &Path) -> Result<(Vec<u8>, Option<String>), String> {
    let raw_file = fs::read(path).map_err(|e| format!("读取 {} 失败: {e}", path.display()))?;
    let mut decoder = ZlibDecoder::new(raw_file.as_slice());
    let mut raw = Vec::new();
    let warn = decoder.read_to_end(&mut raw).err().map(|e| e.to_string());
    Ok((raw, warn))
}

/// 从语言目录的 tfa 分片中提取指定文件。
/// 找不到该文件名返回 `Ok(None)`;索引/档案损坏返回错误。
pub fn extract_from_tfa(lang_dir: &Path, name: &str) -> Result<Option<Vec<u8>>, String> {
    let entries = read_tfi(lang_dir)?;
    let ent = match entries.iter().find(|e| e.name == name) {
        Some(e) => e,
        None => return Ok(None),
    };
    let path = lang_dir.join(format!("archive{}.tfa", ent.archive_index));
    let (raw, read_err) = decode_archive(&path)?;

    if ent.offset.saturating_add(ent.size) > raw.len() {
        return match read_err {
            Some(e) => Err(e),
            None => Err(format!("tfa 内偏移越界: {name}")),
        };
    }
    Ok(Some(raw[ent.offset..ent.offset + ent.size].to_vec()))
}

/// 从 TFA 目录中按扩展名筛选并读取全部文件到内存（如 `".binfab"`），不落盘。
pub fn read_all_from_tfa(lang_dir: &Path, ext_filter: &str) -> Result<Vec<(String, Vec<u8>)>, String> {
    if !lang_dir.is_dir() {
        return Err(format!("源目录不存在: {}", lang_dir.display()));
    }
    let entries = read_tfi(lang_dir)?;
    let filter = ext_filter.to_ascii_lowercase();
    let mut archive_cache: HashMap<i64, (Vec<u8>, Option<String>)> = HashMap::new();
    let mut out = Vec::new();

    for ent in &entries {
        if !filter.is_empty() && !ent.name.to_ascii_lowercase().ends_with(&filter) {
            continue;
        }
        if let std::collections::hash_map::Entry::Vacant(e) = archive_cache.entry(ent.archive_index) {
            let arch_path = lang_dir.join(format!("archive{}.tfa", ent.archive_index));
            e.insert(decode_archive(&arch_path)?);
        }
        let (raw, read_err) = archive_cache
            .get(&ent.archive_index)
            .ok_or("缓存异常")?;
        let end = ent
            .offset
            .checked_add(ent.size)
            .ok_or_else(|| format!("文件偏移溢出: {}", ent.name))?;
        if end > raw.len() {
            return match read_err {
                Some(e) => Err(format!("解压 {} 时失败: {e}", ent.name)),
                None => Err(format!("tfa 内偏移越界: {}", ent.name)),
            };
        }
        out.push((ent.name.clone(), raw[ent.offset..end].to_vec()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// 完整解包 `source_dir` 下的 `index.tfi` + `archiveN.tfa` 到 `output_dir`。
pub fn unpack_tfa_dir(source_dir: &Path, output_dir: &Path) -> Result<TfaUnpackSummary, String> {
    if !source_dir.is_dir() {
        return Err(format!("源目录不存在: {}", source_dir.display()));
    }
    let entries = read_tfi(source_dir)?;
    fs::create_dir_all(output_dir).map_err(|e| format!("创建输出目录失败: {e}"))?;

    let mut archive_cache: HashMap<i64, (Vec<u8>, Option<String>)> = HashMap::new();
    let mut summary = TfaUnpackSummary::default();

    for ent in &entries {
        if let std::collections::hash_map::Entry::Vacant(e) = archive_cache.entry(ent.archive_index) {
            let arch_path = source_dir.join(format!("archive{}.tfa", ent.archive_index));
            let decoded = decode_archive(&arch_path)?;
            if let Some(w) = &decoded.1 {
                if summary.warnings.len() < 20 {
                    summary.warnings.push(format!("archive{}.tfa 解压警告: {w}", ent.archive_index));
                }
            }
            e.insert(decoded);
        }
        let (raw, read_err) = archive_cache
            .get(&ent.archive_index)
            .ok_or("缓存异常")?;
        let end = ent
            .offset
            .checked_add(ent.size)
            .ok_or_else(|| format!("文件偏移溢出: {}", ent.name))?;
        if end > raw.len() {
            return match read_err {
                Some(e) => Err(format!("解压 {} 时失败: {e}", ent.name)),
                None => Err(format!(
                    "tfa 内偏移越界: {} (offset={} size={} total={})",
                    ent.name,
                    ent.offset,
                    ent.size,
                    raw.len()
                )),
            };
        }
        let slice = &raw[ent.offset..end];
        let actual_hash = trove_file_hash_value(slice);
        if actual_hash != ent.hash {
            summary.hash_mismatches += 1;
            if summary.warnings.len() < 20 {
                summary.warnings.push(format!(
                    "哈希不匹配: {} (索引=0x{:08X}, 实际=0x{:08X})",
                    ent.name, ent.hash, actual_hash
                ));
            }
        }
        let out_path = safe_join(output_dir, &ent.name)?;
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
        }
        fs::write(&out_path, slice).map_err(|e| format!("写入 {} 失败: {e}", out_path.display()))?;
        summary.files += 1;
        summary.total_bytes += ent.size as u64;
    }
    summary.archives = archive_cache.len();
    Ok(summary)
}

fn collect_files_recursive(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    let rd = fs::read_dir(dir).map_err(|e| format!("读取目录 {} 失败: {e}", dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let ft = entry.file_type().map_err(|e| e.to_string())?;
        if ft.is_dir() {
            collect_files_recursive(root, &path, out)?;
        } else if ft.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// 将 `source_dir` 打包为 `output_dir` 下的 `archiveN.tfa` + `index.tfi`。
/// 与 TroveWeb / TrovePacker.cs 一致：
/// - 跳过 `.` 开头的隐藏文件
/// - `.ttf` 文件直接原样复制到输出目录，不进 archive
/// - 其余文件按相对路径字典序分配到不超过 `archive_size_limit` 的分片中并 zlib 压缩
pub fn pack_tfa_dir(
    source_dir: &Path,
    output_dir: &Path,
    archive_size_limit: usize,
) -> Result<TfaPackSummary, String> {
    if !source_dir.is_dir() {
        return Err(format!("源目录不存在: {}", source_dir.display()));
    }
    let limit = if archive_size_limit == 0 {
        DEFAULT_ARCHIVE_SIZE_LIMIT
    } else {
        archive_size_limit
    };
    fs::create_dir_all(output_dir).map_err(|e| format!("创建输出目录失败: {e}"))?;

    let mut discovered = Vec::new();
    collect_files_recursive(source_dir, source_dir, &mut discovered)?;
    discovered.sort_by(|a, b| a.0.cmp(&b.0));

    struct PackItem {
        rel: String,
        data: Vec<u8>,
        hash: u32,
        archive_index: i64,
        offset: usize,
    }

    let mut items = Vec::new();
    let mut summary = TfaPackSummary::default();

    for (rel, full_path) in discovered {
        if rel.to_ascii_lowercase().ends_with(".ttf") {
            let dst = safe_join(output_dir, &rel)?;
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
            }
            fs::copy(&full_path, &dst)
                .map_err(|e| format!("复制 TTF {} 失败: {e}", rel))?;
            summary.ttf_copied += 1;
            continue;
        }
        let data = fs::read(&full_path).map_err(|e| format!("读取 {} 失败: {e}", rel))?;
        if data.is_empty() {
            if summary.warnings.len() < 20 {
                summary.warnings.push(format!("已跳过空文件: {rel}"));
            }
            continue;
        }
        let hash = trove_file_hash_value(&data);
        items.push(PackItem {
            rel,
            data,
            hash,
            archive_index: -1,
            offset: 0,
        });
    }

    if items.is_empty() {
        return Err("源目录中没有可打包的非空文件".to_string());
    }

    // 分片分配与压缩
    let mut archive_index: i64 = 0;
    let mut current_start = 0usize;
    let mut current_size = 0usize;

    let flush_archive = |arch_idx: i64, slice: &mut [PackItem], summary: &mut TfaPackSummary| -> Result<(), String> {
        let mut raw = Vec::new();
        let mut offset = 0usize;
        for item in slice.iter_mut() {
            item.archive_index = arch_idx;
            item.offset = offset;
            raw.extend_from_slice(&item.data);
            offset += item.data.len();
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&raw).map_err(|e| format!("压缩失败: {e}"))?;
        let compressed = encoder.finish().map_err(|e| format!("压缩结束失败: {e}"))?;
        let arch_path = output_dir.join(format!("archive{arch_idx}.tfa"));
        fs::write(&arch_path, &compressed)
            .map_err(|e| format!("写入 {} 失败: {e}", arch_path.display()))?;
        summary.uncompressed_bytes += raw.len() as u64;
        summary.compressed_bytes += compressed.len() as u64;
        summary.archives += 1;
        Ok(())
    };

    for i in 0..items.len() {
        let len = items[i].data.len();
        if current_size > 0 && current_size.saturating_add(len) > limit {
            flush_archive(archive_index, &mut items[current_start..i], &mut summary)?;
            archive_index += 1;
            current_start = i;
            current_size = 0;
        }
        current_size = current_size.saturating_add(len);
    }
    if current_start < items.len() {
        flush_archive(archive_index, &mut items[current_start..], &mut summary)?;
    }

    // 写入 index.tfi（已按 relative_path 字节序排序）
    let mut tfi = Vec::new();
    for item in &items {
        write_leb128(&mut tfi, item.rel.len() as u64);
        tfi.extend_from_slice(item.rel.as_bytes());
        write_leb128(&mut tfi, item.archive_index as u64);
        write_leb128(&mut tfi, item.offset as u64);
        write_leb128(&mut tfi, item.data.len() as u64);
        write_leb128(&mut tfi, u64::from(item.hash));
    }
    let tfi_path = output_dir.join("index.tfi");
    fs::write(&tfi_path, &tfi).map_err(|e| format!("写入 index.tfi 失败: {e}"))?;

    summary.files = items.len();
    Ok(summary)
}

/// 从 `font.binfab` 字节中提取 `$Font_OverrideName` 的值(相对路径)。
///
/// 不做 binfab 通用解析(schema 驱动递归易失步),只做定位扫描:键名之后 0..4 字节内
/// 寻找「单字节长度 + 可打印 ASCII 路径」模式(实测布局:键名 0x18 标记 0x1d 长度 路径)。
pub fn font_override_name(data: &[u8]) -> String {
    let key = b"Font_OverrideName";
    let start = match find_subslice(data, key) {
        Some(i) => i,
        None => return String::new(),
    };
    let end = start + key.len();
    for skip in 0..=4usize {
        let idx = end + skip;
        if idx + 1 > data.len() {
            break;
        }
        let n = data[idx] as usize;
        if !(4..=512).contains(&n) || idx + 1 + n > data.len() {
            continue;
        }
        let v = &data[idx + 1..idx + 1 + n];
        if !is_path_like(v) {
            continue;
        }
        return String::from_utf8_lossy(v).to_string();
    }
    String::new()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn is_path_like(v: &[u8]) -> bool {
    if v.is_empty() {
        return false;
    }
    let mut has_slash = false;
    for &b in v {
        if !(0x20..=0x7E).contains(&b) {
            return false;
        }
        if b == b'/' || b == b'\\' {
            has_slash = true;
        }
    }
    has_slash
}

/// 把声明的相对路径安全地落到游戏目录内的绝对路径;非法(绝对/越界)返回空串。
pub fn resolve_declared_font_path(game_dir: &str, declared: &str) -> String {
    let rel = declared.replace('\\', "/");
    if rel.is_empty() || rel.contains("..") {
        return String::new();
    }
    let p = Path::new(game_dir).join(&rel);
    let base = Path::new(game_dir);
    // 规范化后必须仍在游戏目录内
    let norm = normalize_path(&p);
    let norm_base = normalize_path(base);
    let norm_s = norm.to_string_lossy().replace('/', "\\").to_lowercase();
    let base_s = format!(
        "{}\\",
        norm_base
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase()
    );
    if !norm_s.starts_with(&base_s) {
        return String::new();
    }
    p.to_string_lossy().to_string()
}

/// 纯文本路径规范化(不碰文件系统):消解 `.` 与 `..`
fn normalize_path(p: &Path) -> std::path::PathBuf {
    let mut out = std::path::PathBuf::new();
    for comp in p.components() {
        use std::path::Component;
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tfa_pack_unpack_roundtrip_multi_archive() {
        let root = std::env::temp_dir().join(format!("trovepal-tfa-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        let packed = root.join("packed");
        let unpacked = root.join("unpacked");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("a.binfab"), b"hello-a-1234567890").unwrap();
        fs::write(src.join("sub/b.binfab"), b"world-b-0987654321").unwrap();
        fs::write(src.join("font.ttf"), b"fake-ttf").unwrap();

        // 小分片上限，强制分片为多个 archiveN.tfa
        let p = pack_tfa_dir(&src, &packed, 20).expect("pack");
        assert_eq!(p.files, 2);
        assert_eq!(p.ttf_copied, 1);
        assert_eq!(p.archives, 2);
        assert!(packed.join("index.tfi").exists());
        assert!(packed.join("archive0.tfa").exists());
        assert!(packed.join("archive1.tfa").exists());
        assert!(packed.join("font.ttf").exists());

        let u = unpack_tfa_dir(&packed, &unpacked).expect("unpack");
        assert_eq!(u.files, 2);
        assert_eq!(u.archives, 2);
        assert_eq!(u.hash_mismatches, 0);
        assert_eq!(fs::read(unpacked.join("a.binfab")).unwrap(), b"hello-a-1234567890");
        assert_eq!(fs::read(unpacked.join("sub/b.binfab")).unwrap(), b"world-b-0987654321");

        let _ = fs::remove_dir_all(&root);
    }
}
