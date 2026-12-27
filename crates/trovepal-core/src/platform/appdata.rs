//! 应用可写数据目录(`%LOCALAPPDATA%\TrovePalTools`)与旧版数据迁移。
//!
//! 与 1.0.2(Go)行为一致:配置 / 语言包 / 字体库 / 下载缓存 / 状态文件全部落在
//! 用户级数据目录,与程序安装目录解耦——卸载或覆盖安装不会丢数据,也避免往
//! `Program Files` 里写用户文件。
//!
//! 兼容旧内部测试版:它们把这些数据写在 exe 同级,启动时 [`migrate_legacy`]
//! 只复制目标不存在的文件(绝不覆盖新数据)。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// 数据目录名:`%LOCALAPPDATA%\TrovePalTools`
const DIR_NAME: &str = "TrovePalTools";

/// 旧版写在 exe 同级的普通文件
const LEGACY_FILES: [&str; 1] = ["configure.ini"];

/// 旧版写在 exe 同级的目录(缓存类 downloads 不迁移)
const LEGACY_DIRS: [&str; 2] = ["langs", "font"];

/// 当前可执行文件所在目录;取不到时返回 `.`
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 应用数据根目录。`LOCALAPPDATA` 不可用时退回用户缓存目录,再退回 exe 同级。
///
/// `TROVEPAL_DATA_ROOT` 可显式指定根目录:NSH 原型/试验版用它隔离配置、
/// 语言包、字体与缓存,避免和正式 GPUI 版共用 `%LOCALAPPDATA%\TrovePalTools`。
pub fn dir() -> PathBuf {
    if let Some(root) = std::env::var_os("TROVEPAL_DATA_ROOT") {
        if !root.is_empty() {
            return PathBuf::from(root);
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        if !base.is_empty() {
            return PathBuf::from(base).join(DIR_NAME);
        }
    }
    if let Some(cache) = std::env::var_os("USERPROFILE") {
        let cache = PathBuf::from(cache).join("AppData").join("Local");
        if cache.is_dir() {
            return cache.join(DIR_NAME);
        }
    }
    exe_dir()
}

/// 确保数据目录存在并返回。
pub fn ensure() -> io::Result<PathBuf> {
    let dir = dir();
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 把旧版写在 exe 同级的用户数据迁移到 [`dir`],返回被迁移条目的可读描述。
/// 任何单条失败都只跳过该条。
pub fn migrate_legacy() -> Vec<String> {
    migrate_legacy_from(&exe_dir())
}

/// 显式指定旧数据根目录(便于测试)。只复制目标不存在的文件。
pub fn migrate_legacy_from(old_root: &Path) -> Vec<String> {
    let mut migrated = Vec::new();
    let new_dir = match ensure() {
        Ok(d) => d,
        Err(_) => return migrated,
    };
    if same_path(old_root, &new_dir) {
        return migrated;
    }

    for name in LEGACY_FILES {
        if copy_file_if_missing(&old_root.join(name), &new_dir.join(name)) {
            migrated.push(name.to_string());
        }
    }
    for name in LEGACY_DIRS {
        let n = copy_dir_if_missing(&old_root.join(name), &new_dir.join(name));
        if n > 0 {
            migrated.push(format!("{name}/ ({n} files)"));
        }
    }
    migrated
}

/// 复制单个文件;目标已存在则跳过。先写 `.migrate-tmp` 再改名,避免半截文件。
fn copy_file_if_missing(src: &Path, dst: &Path) -> bool {
    if !src.is_file() {
        return false;
    }
    if dst.exists() {
        return false;
    }
    if let Some(parent) = dst.parent() {
        if fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let tmp = dst.with_extension("migrate-tmp");
    if fs::copy(src, &tmp).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, dst).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

/// 递归复制目录中目标不存在的文件,返回复制数量。
fn copy_dir_if_missing(old_dir: &Path, new_dir: &Path) -> usize {
    if !old_dir.is_dir() {
        return 0;
    }
    let mut copied = 0usize;
    copy_dir_walk(old_dir, new_dir, &mut copied);
    copied
}

fn copy_dir_walk(old_dir: &Path, new_dir: &Path, copied: &mut usize) {
    let entries = match fs::read_dir(old_dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            copy_dir_walk(&path, &new_dir.join(&name), copied);
        } else if copy_file_if_missing(&path, &new_dir.join(&name)) {
            *copied += 1;
        }
    }
}

/// 大小写不敏感地比较 Windows 路径。
pub fn same_path(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

/// 可重建缓存目录：`{appdata::dir()}/cache`。
pub fn cache_dir() -> PathBuf {
    dir().join("cache")
}

/// 缓存目录占用统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheUsage {
    pub total_bytes: u64,
    pub file_count: usize,
}

/// 清理缓存目录后的结果统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheClearReport {
    pub freed_bytes: u64,
    pub freed_files: usize,
    pub remaining_bytes: u64,
    pub remaining_files: usize,
    pub failed_entries: usize,
}

/// 统计默认缓存目录占用；目录不存在或不可读时返回全零。
pub fn cache_usage() -> CacheUsage {
    cache_usage_in(&cache_dir())
}

/// 统计指定缓存目录的总字节数与文件数（迭代遍历，跳过符号链接/联接点）。
pub fn cache_usage_in(cache_dir: &Path) -> CacheUsage {
    let Ok(root_md) = fs::symlink_metadata(cache_dir) else {
        return CacheUsage::default();
    };
    if root_md.file_type().is_symlink() || !root_md.is_dir() {
        return CacheUsage::default();
    }

    let mut usage = CacheUsage::default();
    let mut stack = vec![cache_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(md) = fs::symlink_metadata(&path) else {
                continue;
            };
            if md.file_type().is_symlink() {
                continue;
            }
            if md.is_dir() {
                stack.push(path);
            } else if md.is_file() {
                usage.total_bytes = usage.total_bytes.saturating_add(md.len());
                usage.file_count = usage.file_count.saturating_add(1);
            }
        }
    }
    usage
}

/// 清空默认缓存目录下的全部条目（保留目录本身）。
pub fn clear_cache() -> Result<CacheClearReport, String> {
    clear_cache_in(&cache_dir())
}

/// 清空指定缓存目录下的全部条目（保留 `cache_dir` 本身）。
pub fn clear_cache_in(cache_dir: &Path) -> Result<CacheClearReport, String> {
    if !cache_dir.exists() {
        return Ok(CacheClearReport::default());
    }
    let entries = fs::read_dir(cache_dir).map_err(|e| e.to_string())?;
    let mut freed_bytes = 0u64;
    let mut freed_files = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;

    for entry in entries.flatten() {
        remove_entry_recursive(
            &entry.path(),
            &mut freed_bytes,
            &mut freed_files,
            &mut failed,
            &mut first_err,
        );
    }

    let remaining = cache_usage_in(cache_dir);
    if failed > 0 && freed_files == 0 {
        return Err(first_err.unwrap_or_else(|| "无法清理缓存文件".to_string()));
    }
    Ok(CacheClearReport {
        freed_bytes,
        freed_files,
        remaining_bytes: remaining.total_bytes,
        remaining_files: remaining.file_count,
        failed_entries: failed,
    })
}

fn remove_entry_recursive(
    path: &Path,
    freed_bytes: &mut u64,
    freed_files: &mut usize,
    failed: &mut usize,
    first_err: &mut Option<String>,
) {
    let md = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            *failed += 1;
            if first_err.is_none() {
                *first_err = Some(e.to_string());
            }
            return;
        }
    };

    if md.file_type().is_symlink() {
        // Windows 目录联接点需用 remove_dir 删除，不递归跟随目标。
        if let Err(file_err) = fs::remove_file(path) {
            if let Err(dir_err) = fs::remove_dir(path) {
                *failed += 1;
                if first_err.is_none() {
                    *first_err = Some(format!("{file_err}; {dir_err}"));
                }
            }
        }
        return;
    }

    if md.is_dir() {
        match fs::read_dir(path) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    remove_entry_recursive(&entry.path(), freed_bytes, freed_files, failed, first_err);
                }
            }
            Err(e) => {
                *failed += 1;
                if first_err.is_none() {
                    *first_err = Some(e.to_string());
                }
                return;
            }
        }
        if let Err(e) = fs::remove_dir(path) {
            *failed += 1;
            if first_err.is_none() {
                *first_err = Some(e.to_string());
            }
        }
        return;
    }

    let len = md.len();
    match fs::remove_file(path) {
        Ok(()) => {
            *freed_bytes = freed_bytes.saturating_add(len);
            *freed_files = freed_files.saturating_add(1);
        }
        Err(e) => {
            *failed += 1;
            if first_err.is_none() {
                *first_err = Some(e.to_string());
            }
        }
    }
}

/// 将字节数格式化为人类可读的大小文本（B / KB / MB / GB）。
pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    if bytes < 1024 * 1024 {
        let kb = bytes as f64 / 1024.0;
        return if kb >= 100.0 {
            format!("{kb:.0} KB")
        } else {
            format!("{kb:.1} KB")
        };
    }
    if bytes < 1024 * 1024 * 1024 {
        let mb = bytes as f64 / (1024.0 * 1024.0);
        return if mb >= 100.0 {
            format!("{mb:.0} MB")
        } else if mb >= 10.0 {
            format!("{mb:.1} MB")
        } else {
            format!("{mb:.2} MB")
        };
    }
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    format!("{gb:.2} GB")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "trovepal-appdata-{tag}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn cache_usage_missing_dir_is_zero() {
        let root = TempRoot::new("missing");
        let missing = root.0.join("cache");
        assert_eq!(
            cache_usage_in(&missing),
            CacheUsage {
                total_bytes: 0,
                file_count: 0
            }
        );
    }

    #[test]
    fn cache_usage_sums_nested_dirs() {
        let root = TempRoot::new("sum");
        let cache = root.0.join("cache");
        fs::create_dir_all(cache.join("trovesaurus")).unwrap();
        fs::create_dir_all(cache.join("mod-index-v1")).unwrap();
        fs::create_dir_all(cache.join("catalog-thumbs")).unwrap();
        fs::write(cache.join("trovesaurus").join("mods-all.json"), vec![b'a'; 120]).unwrap();
        fs::write(cache.join("mod-index-v1").join("abc.json"), vec![b'b'; 80]).unwrap();
        fs::write(cache.join("catalog-thumbs").join("1.img"), vec![b'c'; 55]).unwrap();

        assert_eq!(
            cache_usage_in(&cache),
            CacheUsage {
                total_bytes: 255,
                file_count: 3
            }
        );
    }

    #[test]
    fn clear_cache_removes_only_cache_contents() {
        let root = TempRoot::new("clear");
        let cache = root.0.join("cache");
        fs::create_dir_all(cache.join("trovesaurus")).unwrap();
        fs::create_dir_all(cache.join("mod-index-v1")).unwrap();
        fs::create_dir_all(cache.join("catalog-thumbs")).unwrap();
        fs::write(cache.join("trovesaurus").join("mods-all.json"), vec![1u8; 300]).unwrap();
        fs::write(cache.join("mod-index-v1").join("target.json"), vec![2u8; 200]).unwrap();
        fs::write(cache.join("catalog-thumbs").join("thumb.bin"), vec![3u8; 100]).unwrap();
        let sibling_ini = root.0.join("configure.ini");
        fs::write(&sibling_ini, b"lang=zh-Hans").unwrap();

        let report = clear_cache_in(&cache).unwrap();
        assert_eq!(
            report,
            CacheClearReport {
                freed_bytes: 600,
                freed_files: 3,
                remaining_bytes: 0,
                remaining_files: 0,
                failed_entries: 0,
            }
        );
        assert!(cache.is_dir());
        assert_eq!(cache_usage_in(&cache), CacheUsage::default());
        assert!(sibling_ini.is_file());
    }

    #[test]
    fn format_bytes_scales() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(15 * 1024), "15.0 KB");
        assert_eq!(format_bytes(256 * 1024), "256 KB");
        assert_eq!(format_bytes(3_586_129), "3.42 MB");
        assert_eq!(format_bytes(25_690_112), "24.5 MB");
        assert_eq!(format_bytes(134_217_728), "128 MB");
        assert_eq!(format_bytes(1_342_177_280), "1.25 GB");
    }
}
