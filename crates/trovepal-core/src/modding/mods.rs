//! 游戏模组扫描与启用/禁用编排(与 TroveTools `ModManagerViewModels` 同源):
//! 列 `<游戏目录>\mods\*.tmod` → 解析头部(作者/包含文件/标签)→ 冲突检测(包含
//! 文件路径交集)→ 启用状态来自 `Trove.cfg [Mods] DisabledMods`;启用一个 mod 时
//! 自动禁用与之冲突的全部 mod。

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};

use crate::game;
use crate::tmod;

/// 扩展名 → 标签稳定码(与参考 `_extensionToTag` 同源;`EXT_ORDER` 即展示顺序)。
/// 标签以稳定码过总线,显示名由前端 `t(modtag.*)` 映射。
const EXT_ORDER: [&str; 8] = [
    ".swf",
    ".blueprint",
    ".pkfx",
    ".png",
    ".dds",
    ".ttf",
    ".bnk",
    ".binfab",
];

fn ext_to_tag(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".swf" => "ui",
        ".blueprint" => "model",
        ".pkfx" => "effect",
        ".png" | ".dds" => "texture",
        ".ttf" => "font",
        ".bnk" => "audio",
        ".binfab" => "preset",
        _ => return None,
    })
}

/// 单个模组的展示信息
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mod {
    pub file_name: String,
    pub file_path: String,
    pub author: String,
    /// tmod 头部 `notes` 属性(作者填写的模组说明)
    pub description: String,
    pub date: String,
    pub tags: Vec<String>,
    pub preview_path: String,
    /// 与之冲突的其它 mod 文件名
    pub conflicts: Vec<String>,
    pub enabled: bool,
    /// `%APPDATA%\Trove\ModCfgs\<fileName>.cfg` 是否存在
    pub has_config: bool,
    /// 模组内是否含 `.swf`(只有含 swf 的模组才能新建配置)
    pub has_swf: bool,
}

/// 计数和完整扫描共用文件筛选规则，损坏的包也算一个模组。
fn mod_entries(dir: &Path) -> Result<impl Iterator<Item = std::fs::DirEntry>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("mods 目录不存在: {e}"))?;
    Ok(entries.flatten().filter_map(|entry| {
        let path = entry.path();
        if !ext_eq(&path, ".tmod") {
            return None;
        }
        // Windows 的目录项已携带类型。符号链接仍跟随目标判断，与完整扫描一致。
        let is_dir = match entry.file_type() {
            Ok(kind) if !kind.is_symlink() => kind.is_dir(),
            _ => path.is_dir(),
        };
        (!is_dir).then_some(entry)
    }))
}

/// 只枚举目录和读取禁用配置，返回 (已启用, 总数)，不打开每个模组。
pub fn counts(game_dir: &str) -> Result<(usize, usize), String> {
    let dir = Path::new(game_dir).join("mods");
    let names = mod_entries(&dir)?.map(|entry| entry.file_name().to_string_lossy().into_owned());
    let disabled = game::disabled_mods();
    Ok(names.fold((0, 0), |(enabled, total), name| {
        let active = !disabled.contains_key(&strip_ext(&name));
        (enabled + usize::from(active), total + 1)
    }))
}

/// 扫描 `game_dir\mods\*.tmod`,返回按文件名升序的模组列表。
/// 单个 tmod 解析失败不中断(以最小信息列出)。
pub fn scan(game_dir: &str) -> Result<Vec<Mod>, String> {
    ModIndex::default().scan(game_dir)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    created: Option<SystemTime>,
}

fn stamp(md: &std::fs::Metadata) -> Option<Stamp> {
    if !md.is_file() {
        return None;
    }
    Some(Stamp {
        size: md.len(),
        modified: md.modified().ok()?,
        created: md.created().ok(),
    })
}

struct IndexedMod {
    stamp: Option<Stamp>,
    read_at: SystemTime,
    info: Mod,
    paths: Arc<[String]>,
    hash: Option<String>,
}

const MEMORY_TTL: Duration = Duration::from_secs(120);
const DISK_TTL: Duration = Duration::from_secs(24 * 3600);
const MAX_SNAPSHOT_FILES: usize = 8;
const STALE_TMP_AGE: Duration = Duration::from_secs(60);

impl IndexedMod {
    fn matches(&self, current: Option<Stamp>, ttl: Duration) -> bool {
        // 不缓存读取失败、损坏头或符号链接。限制同大小且时间戳被还原时的复用期限。
        current.is_some()
            && self.stamp == current
            && self.hash.is_some()
            && self
                .read_at
                .elapsed()
                .is_ok_and(|age| age < ttl)
    }

    fn read(path: &Path, stem: String, stamp: Option<Stamp>) -> Self {
        let mut m = Mod {
            file_name: stem,
            file_path: path.to_string_lossy().to_string(),
            author: String::new(),
            description: String::new(),
            date: String::new(),
            tags: Vec::new(),
            preview_path: String::new(),
            conflicts: Vec::new(),
            enabled: false,
            has_config: false,
            has_swf: false,
        };
        if let Some(modified) = stamp
            .map(|s| s.modified)
            .or_else(|| path.metadata().ok()?.modified().ok())
        {
            m.date = chrono::DateTime::<chrono::Local>::from(modified)
                .format("%Y-%m-%d %H:%M")
                .to_string();
        }
        let mut entry = Self {
            stamp,
            read_at: SystemTime::now(),
            info: m,
            paths: Arc::default(),
            hash: None,
        };
        let Ok(bytes) = tmod::read_header_bytes(path) else {
            return entry;
        };
        let Ok(h) = tmod::parse_header(&bytes) else {
            return entry;
        };
        entry.hash = Some(hex::encode(Md5::digest(&bytes)));
        let m = &mut entry.info;
        m.author = h
            .properties
            .get(tmod::AUTHOR_KEY)
            .cloned()
            .unwrap_or_default();
        m.description = h
            .properties
            .get(tmod::NOTES_KEY)
            .cloned()
            .unwrap_or_default()
            .trim()
            .to_string();
        m.preview_path = h
            .properties
            .get(tmod::PREVIEW_PATH_KEY)
            .cloned()
            .unwrap_or_default();
        let preview_norm = m.preview_path.to_lowercase().replace('\\', "/");
        let mut set: HashSet<String> = HashSet::new();
        for fi in &h.files {
            let p = fi.path.to_lowercase().replace('\\', "/");
            if p.ends_with(".swf") {
                m.has_swf = true;
            }
            set.insert(p);
        }
        // 标签按 EXT_ORDER 固定顺序推导;预览图不计入
        let mut seen: HashSet<&'static str> = HashSet::new();
        for ext in EXT_ORDER {
            let tag = match ext_to_tag(ext) {
                Some(t) => t,
                None => continue,
            };
            if seen.contains(tag) {
                continue;
            }
            let hit = set.iter().any(|p| p != &preview_norm && p.ends_with(ext));
            if hit {
                m.tags.push(tag.to_string());
                seen.insert(tag);
            }
        }
        entry.paths = set.into_iter().collect();
        entry
    }
}

/// 仅保留最近扫描的目标。缓存不包含启禁、配置文件或跨模组冲突等动态状态。
#[derive(Default)]
pub(crate) struct ModIndex {
    dir: std::path::PathBuf,
    entries: HashMap<String, IndexedMod>,
    cache_root: Option<std::path::PathBuf>,
    dirty: bool,
}

const MAX_SNAPSHOT: usize = 16 * 1024 * 1024;
type SnapshotRow = (String, Stamp, SystemTime, Mod, Vec<String>, String);

fn read_snapshot(path: &Path, dir: &Path) -> Option<HashMap<String, IndexedMod>> {
    use std::io::Read;
    let mut data = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_SNAPSHOT as u64 + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > MAX_SNAPSHOT {
        return None;
    }
    let (saved, rows): (std::path::PathBuf, Vec<SnapshotRow>) =
        serde_json::from_slice(&data).ok()?;
    if saved != dir {
        return None;
    }
    let mut entries = HashMap::with_capacity(rows.len());
    for (name, stamp, read_at, mut info, paths, hash) in rows {
        if Path::new(&name).file_name()?.to_str()? != name
            || hash.len() != 32
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return None;
        }
        info.file_path = dir.join(&name).to_string_lossy().into_owned();
        info.file_name = strip_ext(&name);
        info.conflicts.clear();
        info.has_config = false;
        let entry = IndexedMod {
            stamp: Some(stamp),
            read_at,
            info,
            paths: paths.into(),
            hash: Some(hash),
        };
        if entry.matches(Some(stamp), DISK_TTL) {
            entries.insert(name, entry);
        }
    }
    Some(entries)
}

fn cleanup_cache_dir(cache_root: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(cache_root) else {
        return;
    };
    let mut snapshots: Vec<(std::path::PathBuf, SystemTime)> = Vec::new();
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_file() {
            continue;
        }
        let path = entry.path();
        let ext = path.extension().and_then(|e| e.to_str());
        if ext.is_some_and(|e| e.eq_ignore_ascii_case("tmp")) {
            if entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age >= STALE_TMP_AGE)
            {
                let _ = std::fs::remove_file(&path);
            }
        } else if ext.is_some_and(|e| e.eq_ignore_ascii_case("json")) {
            let modified = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            snapshots.push((path, modified));
        }
    }
    if snapshots.len() <= MAX_SNAPSHOT_FILES {
        return;
    }
    snapshots.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let mut remaining = snapshots.len();
    for (path, _) in snapshots {
        if remaining <= MAX_SNAPSHOT_FILES {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(path).is_ok() {
            remaining -= 1;
        }
    }
}

impl ModIndex {
    // 只有长驻 Service 使用磁盘快照，独立 scan/local_hashes 保持无副作用。
    pub(crate) fn persistent() -> Self {
        Self {
            cache_root: Some(crate::appdata::dir().join("cache/mod-index-v1")),
            ..Self::default()
        }
    }

    fn ttl(&self) -> Duration {
        if self.cache_root.is_some() {
            DISK_TTL
        } else {
            MEMORY_TTL
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.entries.clear();
        self.dirty = true;
        if let Some(path) = self.snapshot_path() {
            let _ = std::fs::remove_file(path);
        }
    }

    fn snapshot_path(&self) -> Option<std::path::PathBuf> {
        if !self.dir.is_absolute() {
            return None;
        }
        let key = hex::encode(Md5::digest(self.dir.to_str()?.as_bytes()));
        Some(self.cache_root.as_ref()?.join(format!("{key}.json")))
    }

    fn select_dir(&mut self, dir: &Path) {
        if self.dir == dir {
            return;
        }
        self.entries.clear();
        self.dir = dir.to_owned();
        if self.dirty {
            return;
        }
        let Some(path) = self.snapshot_path() else {
            return;
        };
        if let Some(entries) = read_snapshot(&path, dir) {
            self.entries = entries;
        }
    }

    fn save(&self) -> std::io::Result<()> {
        use std::io::Write;
        let Some(path) = self.snapshot_path() else {
            return Ok(());
        };
        let mut rows = Vec::new();
        for (name, e) in &self.entries {
            if let (Some(stamp), Some(hash)) = (e.stamp, &e.hash) {
                rows.push((name, stamp, e.read_at, &e.info, &*e.paths, hash));
            }
        }
        let data = serde_json::to_vec(&(&self.dir, rows))?;
        if data.len() > MAX_SNAPSHOT {
            return Ok(());
        }
        std::fs::create_dir_all(path.parent().unwrap())?;
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), id));
        let mut file = std::fs::File::create_new(&tmp)?;
        let result = file.write_all(&data);
        drop(file);
        let result = result.and_then(|_| std::fs::rename(&tmp, &path));
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        } else if let Some(parent) = path.parent() {
            cleanup_cache_dir(parent, &path);
        }
        result
    }

    pub(crate) fn scan(&mut self, game_dir: &str) -> Result<Vec<Mod>, String> {
        let dir = Path::new(game_dir).join("mods");
        self.select_dir(&dir);
        let ttl = self.ttl();
        let mut files: Vec<_> = mod_entries(&dir)?
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    e.metadata().ok().and_then(|m| stamp(&m)),
                )
            })
            .collect();
        files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let disabled = game::disabled_mods();
        let mut list = Vec::with_capacity(files.len());
        let mut paths = Vec::with_capacity(files.len());
        let mut next = HashMap::with_capacity(files.len());
        for (name, current) in files {
            let previous = self.entries.remove(&name);
            let had_cached = previous.as_ref().is_some_and(|e| e.hash.is_some());
            let entry = previous
                .filter(|old| self.dir == dir && old.matches(current, ttl))
                .unwrap_or_else(|| {
                    let item = IndexedMod::read(&dir.join(&name), strip_ext(&name), current);
                    self.dirty |= had_cached || (item.hash.is_some() && current.is_some());
                    item
                });
            let mut info = entry.info.clone();
            info.enabled = !disabled.contains_key(&info.file_name);
            list.push(info);
            paths.push(Arc::clone(&entry.paths));
            next.insert(name, entry);
        }
        self.dirty |= !self.entries.is_empty();
        self.entries = next;
        if self.dirty {
            // 缓存不可写不影响真实目录的扫描结果。
            let _ = self.save();
            self.dirty = false;
        }
        fill_conflicts(&mut list, &paths);
        Ok(list)
    }

    pub(crate) fn hashes(&mut self, game_dir: &str) -> Result<HashMap<String, String>, String> {
        let dir = Path::new(game_dir).join("mods");
        self.select_dir(&dir);
        let ttl = self.ttl();
        let mut out = HashMap::new();
        for file in mod_entries(&dir)? {
            let name = file.file_name().to_string_lossy().into_owned();
            if let Some(hash) = self
                .entries
                .get(&name)
                .filter(|e| {
                    self.dir == dir && e.matches(file.metadata().ok().and_then(|m| stamp(&m)), ttl)
                })
                .and_then(|e| e.hash.as_ref())
            {
                out.insert(strip_ext(&name), hash.clone());
            } else if let Ok(hash) = content_hash(&file.path()) {
                out.insert(strip_ext(&name), hash);
            } else {
                crate::diag::debug(
                    "mods",
                    format!("读取模组哈希失败 file={}", file.path().display()),
                );
            }
        }
        Ok(out)
    }
}

/// 一次遍历代替每个模组一次文件探测。枚举失败时仍按原路径逐一检查。
pub(crate) fn mark_configs(list: &mut [Mod], dir: &Path) {
    let names = (|| -> std::io::Result<HashSet<String>> {
        let mut names = HashSet::new();
        for file in std::fs::read_dir(dir)? {
            let file = file?;
            if !ext_eq(&file.path(), ".cfg") {
                continue;
            }
            let kind = file.file_type()?;
            if kind.is_dir() || (kind.is_symlink() && !file.path().is_file()) {
                continue;
            }
            let mut name = file.file_name().to_string_lossy().into_owned();
            if cfg!(windows) {
                name.make_ascii_lowercase();
            }
            names.insert(name);
        }
        Ok(names)
    })();
    for m in list {
        let mut name = format!("{}.cfg", m.file_name);
        m.has_config = match &names {
            Ok(names) => {
                if cfg!(windows) {
                    name.make_ascii_lowercase();
                }
                names.contains(&name)
                    || (cfg!(windows) && !name.is_ascii() && dir.join(&name).is_file())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => dir.join(&name).is_file(),
        };
    }
}

fn fill_conflicts(list: &mut [Mod], paths: &[Arc<[String]>]) {
    // 仅比较共享同一归一化文件路径的模组。
    let mut owners: HashMap<&str, Vec<usize>> = HashMap::new();
    for (ix, files) in paths.iter().enumerate() {
        for file in files.iter() {
            owners.entry(file.as_str()).or_default().push(ix);
        }
    }
    for (ix, files) in paths.iter().enumerate() {
        let mut seen = HashSet::new();
        let mut conflicts = Vec::new();
        for file in files.iter() {
            for &other in &owners[file.as_str()] {
                if other != ix && seen.insert(other) {
                    conflicts.push(list[other].file_name.clone());
                }
            }
        }
        conflicts.sort();
        list[ix].conflicts = conflicts;
    }
}

/// 删除 `game_dir\mods\` 下的 `<fileName>.tmod`(文件名不含扩展名)。
/// 三层校验防越权删除:拒绝空名、路径分隔符、上级引用与 Windows 非法字符;
/// 解析后的路径必须仍位于 mods 目录内;目标必须是普通文件(不误删同名目录/链接)。
pub fn delete_file(game_dir: &str, file_name: &str) -> Result<(), String> {
    let name = file_name.trim();
    if name.is_empty() {
        return Err("模组文件名为空".to_string());
    }
    if name.to_lowercase().ends_with(".tmod") {
        return Err(format!("模组文件名不应包含扩展名: {file_name}"));
    }
    if name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*'])
        || name.contains(['\0', '\r', '\n', '\t'])
        || name == "."
        || name == ".."
        || name.contains("..")
    {
        return Err(format!("非法模组文件名 {file_name:?}"));
    }

    let mods_dir = Path::new(game_dir).join("mods");
    let path = mods_dir.join(format!("{name}.tmod"));
    if path.parent() != Some(mods_dir.as_path()) {
        return Err(format!("非法模组文件名 {file_name:?}"));
    }

    let meta = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("模组 {name} 不存在(可能已被删除或移动)"));
        }
        Err(e) => return Err(format!("无法读取模组 {name}: {e}")),
    };
    if !meta.is_file() {
        return Err(format!("{name}.tmod 不是普通文件,无法删除"));
    }
    std::fs::remove_file(&path).map_err(|e| format!("删除 {name}.tmod 失败: {e}"))
}

/// 启禁所需的最小模组元数据。`set_enabled` 过去内部全量 [`scan`] 只为拿
/// author/冲突表——点一次启禁 = 一次全目录头部解析(大模组目录 = 全部 tmod 读盘)。
/// 模组页手里就有整份列表,直接传进来。
#[derive(Debug, Clone)]
pub struct EnabledMeta {
    pub file_name: String,
    pub author: String,
    pub conflicts: Vec<String>,
}

/// 切换 mod 启用/禁用并写回 `Trove.cfg`:
/// 禁用 = 把自己加入 `DisabledMods`;启用 = 移除自己,并自动禁用与之冲突的全部 mod。
/// `known` 由调用方从既有模组列表传入(见 [`EnabledMeta`]),本函数不再自行扫描;
/// 文件存在性由 `service::toggle_mod` 把关。
pub fn set_enabled(file_name: &str, enable: bool, known: &[EnabledMeta]) -> Result<(), String> {
    let target = known
        .iter()
        .find(|m| m.file_name.eq_ignore_ascii_case(file_name))
        .ok_or_else(|| format!("未找到模组 {file_name}"))?;

    let mut m: HashMap<String, String> = game::disabled_mods();
    if enable {
        m.remove(&target.file_name);
        for c in &target.conflicts {
            let author = known
                .iter()
                .find(|it| it.file_name.eq_ignore_ascii_case(c))
                .map(|it| it.author.clone())
                .unwrap_or_default();
            m.insert(c.clone(), author);
        }
    } else if !m.contains_key(&target.file_name) {
        m.insert(target.file_name.clone(), target.author.clone());
    }
    game::set_disabled_mods(&m)
}

fn ext_eq(p: &Path, want: &str) -> bool {
    p.extension()
        .map(|e| format!(".{}", e.to_string_lossy()).eq_ignore_ascii_case(want))
        .unwrap_or(false)
}

/// 模组内容哈希(小写 hex)。
///
/// **算法 = MD5(文件头部区,即前 header_size 字节)**——这是 Trovesaurus 的模组
/// 身份:`mods-all` 里 `downloads[].hash` 与 `mods-hashes-to-mods` 接口接受的值都
/// 是它(2026-11-21 用两个不同年代的上传件 + 接口回查三重实证;zip 上传则是
/// 整文件字节 MD5)。头部区含元数据与文件索引(每文件带内容 FNV 哈希),任何
/// 内容变化都会体现,且**只需流式读头部,不解压数据段**。
/// 算法由 TrovePal 自行反推,参考管理器的实现未公开。
pub fn content_hash(path: &Path) -> Result<String, String> {
    Ok(hex::encode(Md5::digest(tmod::read_header_bytes(path)?)))
}

/// `{模组名(不含扩展名) -> 内容哈希(小写)}`,供目录页安装态比对。
/// 头损坏/哈希失败的不收录。只读头部,101 个模组毫秒级,可放心在后台任务跑。
pub fn local_hashes(game_dir: &str) -> Result<HashMap<String, String>, String> {
    ModIndex::default().hashes(game_dir)
}

/// 更新替换事务:旧副本先改名 `<stem>.tmod.bak` 让位,再执行 `import`;
/// 导入成功删 bak,失败改名回滚(旧文件永不真删)。
///
/// 为什么不让 modimport 直接覆盖:它的「拒绝同名覆盖」是导入链的数据安全闸
/// (拖入压缩包也走),不能为更新流开后门;这里用改名让位,同名/改名落盘都通吃。
pub fn replace_import(
    game_dir: &str,
    replace_stem: &str,
    import: impl FnOnce() -> Result<crate::modimport::TmodImportResult, String>,
) -> Result<crate::modimport::TmodImportResult, String> {
    let old = Path::new(game_dir)
        .join("mods")
        .join(format!("{replace_stem}.tmod"));
    let bak = old.with_extension("tmod.bak");
    let renamed = std::fs::rename(&old, &bak).is_ok();
    if !renamed {
        // 更新路径下旧文件本应存在；不存在时仍继续导入（可能是上次残留已清）。
        crate::diag::debug(
            "mods",
            format!("更新替换: 旧副本不存在或无法让位 old={}", old.display()),
        );
    }
    let res = import().and_then(|result| {
        if !result.failed.is_empty() {
            Err(format!("替换包存在失败条目: {}", result.failed.join(", ")))
        } else if result.imported.is_empty() {
            Err("替换包没有成功导入任何模组".to_string())
        } else {
            Ok(result)
        }
    });
    match (&res, renamed) {
        (Ok(_), true) => {
            let _ = std::fs::remove_file(&bak);
        }
        (Err(e), true) => {
            if let Err(rollback) = std::fs::rename(&bak, &old) {
                // 回滚失败 = 用户旧模组只剩 .tmod.bak，必须留下明确线索。
                crate::diag::error(
                    "mods",
                    format!(
                        "更新失败且回滚旧副本失败 old={} bak={} import_err={e} err={rollback}",
                        old.display(),
                        bak.display()
                    ),
                );
            } else {
                crate::diag::warn(
                    "mods",
                    format!("更新失败已回滚旧副本 stem={replace_stem} err={e}"),
                );
            }
        }
        _ => {}
    }
    res
}

fn strip_ext(name: &str) -> String {
    match name.rfind('.') {
        Some(i) => name[..i].to_string(),
        None => name.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use md5::{Digest, Md5};
    use std::io::Write;

    struct TestDataRootGuard(Option<std::ffi::OsString>);

    impl Drop for TestDataRootGuard {
        fn drop(&mut self) {
            if let Some(root) = self.0.take() {
                std::env::set_var("TROVEPAL_DATA_ROOT", root);
            } else {
                std::env::remove_var("TROVEPAL_DATA_ROOT");
            }
        }
    }

    fn isolate_data_root(path: &Path) -> TestDataRootGuard {
        std::fs::create_dir_all(path).unwrap();
        let previous = std::env::var_os("TROVEPAL_DATA_ROOT");
        std::env::set_var("TROVEPAL_DATA_ROOT", path);
        TestDataRootGuard(previous)
    }

    #[test]
    fn counts_match_scan_for_mixed_entries() {
        let root = std::env::temp_dir().join(format!("trovepal-counts-{}", std::process::id()));
        let dir = root.join("mods");
        let game_dir = root.to_str().unwrap();
        assert!(counts(game_dir).is_err());
        std::fs::create_dir_all(dir.join("nested.tmod")).unwrap();
        assert_eq!(counts(game_dir).unwrap(), (0, 0));
        for name in ["broken.tmod", "multi.dot.TMOD", "ignore.tmod.bak"] {
            std::fs::write(dir.join(name), b"invalid").unwrap();
        }
        let list = scan(game_dir).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(
            counts(game_dir).unwrap(),
            (list.iter().filter(|m| m.enabled).count(), 2)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// content_hash = MD5(头部区字节):与手工按 HeaderSize 截取计算逐字一致。
    /// 这正是 Trovesaurus 的模组身份哈希(实证记录见函数文档)。
    #[test]
    fn content_hash_is_md5_of_header_region() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-mods-hash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("demo.tmod");
        let blob = tmod::build(&tmod::BuildInput {
            name: "demo".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: "preview.png".into(),
            files: vec![tmod::BuildFile {
                trove_path: "ui/a.png".into(),
                data: vec![1, 2, 3, 4],
            }],
        })
        .unwrap();
        std::fs::write(&p, &blob).unwrap();

        let got = content_hash(&p).unwrap();
        let header_size = u64::from_le_bytes(blob[..8].try_into().unwrap()) as usize;
        let mut h = Md5::new();
        h.update(&blob[..header_size]);
        assert_eq!(got, hex::encode(h.finalize()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_reports_each_conflicting_mod_once_in_sorted_order() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-mod-conflicts-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mods_dir = dir.join("mods");
        std::fs::create_dir_all(&mods_dir).unwrap();
        for (name, paths) in [
            ("a", &["UI/x.swf", "ui/y.swf"][..]),
            ("b", &["ui/x.swf", "ui/y.swf"][..]),
            ("c", &["ui/y.swf"][..]),
            ("d", &["ui/z.swf"][..]),
        ] {
            let blob = tmod::build(&tmod::BuildInput {
                name: name.into(),
                author: String::new(),
                game_version: String::new(),
                tags: String::new(),
                notes: String::new(),
                preview_path: String::new(),
                files: paths
                    .iter()
                    .map(|path| tmod::BuildFile {
                        trove_path: (*path).into(),
                        data: vec![1],
                    })
                    .collect(),
            })
            .unwrap();
            std::fs::write(mods_dir.join(format!("{name}.tmod")), blob).unwrap();
        }

        let game = dir.to_str().unwrap();
        let new_index = || ModIndex {
            cache_root: Some(dir.join("cache")),
            ..ModIndex::default()
        };
        let mut index = new_index();
        let result = index.scan(game).unwrap();
        let snapshot = index.snapshot_path().unwrap();
        let first_read = index.entries["a.tmod"].read_at;
        let mut index = new_index();
        assert_eq!(index.hashes(game).unwrap(), local_hashes(game).unwrap());
        assert_eq!(index.entries["a.tmod"].read_at, first_read);
        assert_eq!(
            format!("{:?}", index.scan(game).unwrap()),
            format!("{result:?}")
        );
        assert!(read_snapshot(&snapshot, &dir.join("other")).is_none());
        index.entries.get_mut("a.tmod").unwrap().read_at = SystemTime::UNIX_EPOCH;
        index.save().unwrap();
        let restored = read_snapshot(&snapshot, &mods_dir).unwrap();
        assert!(!restored.contains_key("a.tmod"));
        assert!(restored.contains_key("b.tmod"));
        std::fs::write(&snapshot, b"{").unwrap();
        let mut index = new_index();
        assert_eq!(
            format!("{:?}", index.scan(game).unwrap()),
            format!("{result:?}")
        );
        index.invalidate();
        assert!(!snapshot.exists());
        index.scan(game).unwrap();
        let original = Arc::clone(&index.entries["a.tmod"].paths);
        assert_eq!(index.hashes(game).unwrap(), local_hashes(game).unwrap());

        std::fs::remove_file(mods_dir.join("c.tmod")).unwrap();
        std::fs::copy(mods_dir.join("d.tmod"), mods_dir.join("b.tmod")).unwrap();
        assert_eq!(index.hashes(game).unwrap(), local_hashes(game).unwrap());
        let mut refreshed = index.scan(game).unwrap();
        assert!(Arc::ptr_eq(&original, &index.entries["a.tmod"].paths));
        assert_eq!(refreshed.len(), 3);
        assert!(refreshed[0].conflicts.is_empty());
        assert_eq!(refreshed[1].conflicts, ["d"]);
        std::fs::write(dir.join("a.cfg"), b"").unwrap();
        std::fs::create_dir(dir.join("b.cfg")).unwrap();
        mark_configs(&mut refreshed, &dir);
        assert!(refreshed[0].has_config);
        assert!(!refreshed[1].has_config);
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(result[0].conflicts, ["b", "c"]);
        assert_eq!(result[1].conflicts, ["a", "c"]);
        assert_eq!(result[2].conflicts, ["a", "b"]);
        assert!(result[3].conflicts.is_empty());
    }

    #[test]
    fn persistent_index_handles_corrupt_replacement_clock_rollback_and_target_isolation() {
        let root = std::env::temp_dir().join(format!(
            "trovepal-persistent-edge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cache_root = root.join("cache");
        let game_a = root.join("game_a");
        let game_b = root.join("game_b");
        let mods_a = game_a.join("mods");
        let mods_b = game_b.join("mods");
        std::fs::create_dir_all(&mods_a).unwrap();
        std::fs::create_dir_all(&mods_b).unwrap();

        let build_blob = |author: &str, file_path: &str| {
            tmod::build(&tmod::BuildInput {
                name: "same".into(),
                author: author.into(),
                game_version: "1.0".into(),
                tags: String::new(),
                notes: String::new(),
                preview_path: String::new(),
                files: vec![tmod::BuildFile {
                    trove_path: file_path.into(),
                    data: vec![1, 2],
                }],
            })
            .unwrap()
        };
        let blob_a = build_blob("author_a", "ui/a.swf");
        let blob_b = build_blob("author_b", "ui/b.swf");
        std::fs::write(mods_a.join("same.tmod"), &blob_a).unwrap();
        std::fs::write(mods_b.join("same.tmod"), &blob_b).unwrap();

        let new_index = || ModIndex {
            cache_root: Some(cache_root.clone()),
            ..ModIndex::default()
        };
        let mut idx_a = new_index();
        let list_a = idx_a.scan(game_a.to_str().unwrap()).unwrap();
        let snap_a = idx_a.snapshot_path().unwrap();
        let hashes_a = idx_a.hashes(game_a.to_str().unwrap()).unwrap();
        assert_eq!(list_a[0].author, "author_a");

        let mut idx_b = new_index();
        let list_b = idx_b.scan(game_b.to_str().unwrap()).unwrap();
        let snap_b = idx_b.snapshot_path().unwrap();
        let hashes_b = idx_b.hashes(game_b.to_str().unwrap()).unwrap();
        assert_eq!(list_b[0].author, "author_b");
        assert_ne!(snap_a, snap_b);
        assert_ne!(hashes_a["same"], hashes_b["same"]);

        // 合法模组被破坏成损坏文件后，磁盘快照必须移除旧缓存条目
        std::fs::write(mods_a.join("same.tmod"), b"corrupt").unwrap();
        let corrupt_scan = idx_a.scan(game_a.to_str().unwrap()).unwrap();
        assert_eq!(corrupt_scan[0].author, "");
        let restored = read_snapshot(&snap_a, &mods_a).unwrap();
        assert!(!restored.contains_key("same.tmod"));

        // 恢复合法文件，构造时间回拨（未来 read_at），加载快照必须丢弃该条目并重读
        std::fs::write(mods_a.join("same.tmod"), &blob_a).unwrap();
        idx_a.scan(game_a.to_str().unwrap()).unwrap();
        idx_a.entries.get_mut("same.tmod").unwrap().read_at =
            SystemTime::now() + Duration::from_secs(60);
        idx_a.save().unwrap();
        let rolled_back = read_snapshot(&snap_a, &mods_a).unwrap();
        assert!(rolled_back.is_empty());

        let mut fresh_a = new_index();
        let reread = fresh_a.scan(game_a.to_str().unwrap()).unwrap();
        assert_eq!(reread[0].author, "author_a");
        assert_eq!(
            fresh_a.hashes(game_a.to_str().unwrap()).unwrap()["same"],
            hashes_a["same"]
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn persistent_index_reuses_entries_across_hours_and_expires_after_disk_ttl() {
        let root = std::env::temp_dir().join(format!(
            "trovepal-persistent-ttl-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cache_root = root.join("cache");
        let game = root.join("game");
        let mods = game.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        let blob = tmod::build(&tmod::BuildInput {
            name: "demo".into(),
            author: "ttl_author".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: String::new(),
            files: vec![tmod::BuildFile {
                trove_path: "ui/a.swf".into(),
                data: vec![1, 2],
            }],
        })
        .unwrap();
        std::fs::write(mods.join("demo.tmod"), &blob).unwrap();

        let new_index = || ModIndex {
            cache_root: Some(cache_root.clone()),
            ..ModIndex::default()
        };
        let mut idx = new_index();
        idx.scan(game.to_str().unwrap()).unwrap();
        let snap = idx.snapshot_path().unwrap();
        let three_hours_ago = SystemTime::now() - Duration::from_secs(3 * 3600);
        idx.entries.get_mut("demo.tmod").unwrap().read_at = three_hours_ago;
        idx.save().unwrap();
        let mut restarted = new_index();
        let list = restarted.scan(game.to_str().unwrap()).unwrap();
        assert_eq!(list[0].author, "ttl_author");
        assert_eq!(restarted.entries["demo.tmod"].read_at, three_hours_ago);

        restarted.entries.get_mut("demo.tmod").unwrap().read_at =
            SystemTime::now() - Duration::from_secs(25 * 3600);
        restarted.save().unwrap();
        assert!(read_snapshot(&snap, &mods).unwrap().is_empty());

        let mut expired = new_index();
        let list = expired.scan(game.to_str().unwrap()).unwrap();
        assert_eq!(list[0].author, "ttl_author");
        assert!(expired.entries["demo.tmod"].read_at > three_hours_ago);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_cache_dir_removes_stale_tmp_and_caps_json_snapshots() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-cache-clean-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stale_tmp = dir.join("stale.1.0.tmp");
        let fresh_tmp = dir.join("fresh.1.1.tmp");
        {
            let f = std::fs::File::create(&stale_tmp).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(120))
                .unwrap();
        }
        std::fs::write(&fresh_tmp, b"busy").unwrap();

        let keep = dir.join("keep.json");
        {
            let f = std::fs::File::create(&keep).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(10_000))
                .unwrap();
        }
        let base = SystemTime::now() - Duration::from_secs(500);
        for i in 0..10 {
            let p = dir.join(format!("snap-{i:02}.json"));
            let f = std::fs::File::create(&p).unwrap();
            f.set_modified(base + Duration::from_secs(i as u64)).unwrap();
        }

        cleanup_cache_dir(&dir, &keep);
        assert!(!stale_tmp.exists());
        assert!(fresh_tmp.exists());
        assert!(keep.exists());
        let json_files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(json_files.len(), MAX_SNAPSHOT_FILES);
        assert!(!json_files.contains(&"snap-00.json".to_string()));
        assert!(!json_files.contains(&"snap-01.json".to_string()));
        assert!(!json_files.contains(&"snap-02.json".to_string()));
        assert!(json_files.contains(&"snap-09.json".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// local_hashes 只收录合法 tmod 的哈希,键不含扩展名。
    #[test]
    fn local_hashes_scans_tmods_only() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-local-hashes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mods = dir.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        let blob = tmod::build(&tmod::BuildInput {
            name: "demo".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: String::new(),
            files: vec![tmod::BuildFile {
                trove_path: "x.bin".into(),
                data: vec![9, 9, 9],
            }],
        })
        .unwrap();
        std::fs::write(mods.join("Demo.tmod"), &blob).unwrap();
        std::fs::write(mods.join("junk.txt"), b"not a mod").unwrap();

        let map = local_hashes(dir.to_str().unwrap()).unwrap();
        assert_eq!(map.len(), 1);
        let direct = content_hash(&mods.join("Demo.tmod")).unwrap();
        assert_eq!(map.get("Demo").map(String::as_str), Some(direct.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 更新替换事务:导入成功删 bak;导入失败旧文件原位回滚。
    #[test]
    fn replace_import_commits_on_success_and_rolls_back_on_failure() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-replace-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let mods = dir.join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        std::fs::write(mods.join("Demo.tmod"), b"old-bytes").unwrap();

        // 成功分支:新文件落盘,旧文件与 bak 都消失
        let ok = replace_import(dir.to_str().unwrap(), "Demo", || {
            std::fs::write(mods.join("Demo.tmod"), b"new-bytes")
                .map(|()| crate::modimport::TmodImportResult {
                    imported: vec!["Demo".to_string()],
                    ..Default::default()
                })
                .map_err(|e| e.to_string())
        });
        assert!(ok.is_ok());
        assert_eq!(std::fs::read(mods.join("Demo.tmod")).unwrap(), b"new-bytes");
        assert!(!mods.join("Demo.tmod.bak").exists());

        // 失败分支:导入失败,当时版本(new-bytes)原位恢复
        let err = replace_import(
            dir.to_str().unwrap(),
            "Demo",
            || Err("导入失败".to_string()),
        );
        assert!(err.is_err());
        assert_eq!(std::fs::read(mods.join("Demo.tmod")).unwrap(), b"new-bytes");
        assert!(!mods.join("Demo.tmod.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_import_rolls_back_when_archive_entries_all_fail() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-replace-import-failed-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let game_dir = dir.join("game");
        let mods = game_dir.join("mods");
        let archive = dir.join("bad.zip");
        let data_root = dir.join("data");
        std::fs::create_dir_all(&mods).unwrap();
        let _data_root = isolate_data_root(&data_root);

        let old_blob = tmod::build(&tmod::BuildInput {
            name: "Demo".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: String::new(),
            files: vec![tmod::BuildFile {
                trove_path: "ui/old.swf".into(),
                data: vec![1, 2, 3],
            }],
        })
        .unwrap();
        let old_hash = {
            let header_size = u64::from_le_bytes(old_blob[..8].try_into().unwrap()) as usize;
            let mut hash = Md5::new();
            hash.update(&old_blob[..header_size]);
            hex::encode(hash.finalize())
        };
        let old_path = mods.join("Demo.tmod");
        let bak_path = mods.join("Demo.tmod.bak");
        std::fs::write(&old_path, &old_blob).unwrap();

        let file = std::fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("Bad.tmod", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"corrupt tmod bytes").unwrap();
        zip.finish().unwrap();

        let result = replace_import(game_dir.to_str().unwrap(), "Demo", || {
            crate::modimport::import_path(game_dir.to_str().unwrap(), &archive)
        });

        assert!(
            old_path.exists() || bak_path.exists(),
            "旧模组和 .bak 均丢失"
        );
        let preserved = if old_path.exists() {
            &old_path
        } else {
            &bak_path
        };
        assert_eq!(std::fs::read(preserved).unwrap(), old_blob);
        assert_eq!(content_hash(preserved).unwrap(), old_hash);
        assert!(result.is_err(), "有失败条目的包必须使替换失败: {result:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_import_rejects_archive_with_no_imported_mods() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-replace-import-empty-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let game_dir = dir.join("game");
        let mods = game_dir.join("mods");
        let archive = dir.join("empty.zip");
        std::fs::create_dir_all(&mods).unwrap();
        let _data_root = isolate_data_root(&dir.join("data"));
        let old_path = mods.join("Demo.tmod");
        std::fs::write(&old_path, b"old mod bytes").unwrap();
        zip::ZipWriter::new(std::fs::File::create(&archive).unwrap())
            .finish()
            .unwrap();

        let result = replace_import(game_dir.to_str().unwrap(), "Demo", || {
            crate::modimport::import_path(game_dir.to_str().unwrap(), &archive)
        });

        assert!(result.is_err(), "没有导入模组不能提交替换");
        assert_eq!(std::fs::read(&old_path).unwrap(), b"old mod bytes");
        assert!(!mods.join("Demo.tmod.bak").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replace_import_keeps_successful_entries_and_restores_old_mod_on_partial_failure() {
        let dir = std::env::temp_dir().join(format!(
            "trovepal-replace-import-partial-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let game_dir = dir.join("game");
        let mods = game_dir.join("mods");
        let archive = dir.join("partial.zip");
        std::fs::create_dir_all(&mods).unwrap();
        let _data_root = isolate_data_root(&dir.join("data"));
        let old_blob = tmod::build(&tmod::BuildInput {
            name: "Demo".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: String::new(),
            files: vec![tmod::BuildFile {
                trove_path: "ui/old.swf".into(),
                data: vec![1],
            }],
        })
        .unwrap();
        let old_path = mods.join("Demo.tmod");
        let bak_path = mods.join("Demo.tmod.bak");
        std::fs::write(&old_path, &old_blob).unwrap();

        let replacement_blob = tmod::build(&tmod::BuildInput {
            name: "Demo".into(),
            author: "tester".into(),
            game_version: "2.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: String::new(),
            files: vec![tmod::BuildFile {
                trove_path: "ui/new.swf".into(),
                data: vec![3],
            }],
        })
        .unwrap();
        let good_blob = tmod::build(&tmod::BuildInput {
            name: "Good".into(),
            author: "tester".into(),
            game_version: "1.0".into(),
            tags: String::new(),
            notes: String::new(),
            preview_path: String::new(),
            files: vec![tmod::BuildFile {
                trove_path: "ui/good.swf".into(),
                data: vec![2],
            }],
        })
        .unwrap();
        let file = std::fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("Demo.tmod", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&replacement_blob).unwrap();
        zip.start_file("Good.tmod", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&good_blob).unwrap();
        zip.start_file("Bad.tmod", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"corrupt tmod bytes").unwrap();
        zip.finish().unwrap();

        let result = replace_import(game_dir.to_str().unwrap(), "Demo", || {
            crate::modimport::import_path(game_dir.to_str().unwrap(), &archive)
        });

        assert!(result.is_err(), "部分失败的替换必须整体报告失败");
        assert_eq!(std::fs::read(&old_path).unwrap(), old_blob);
        assert!(!bak_path.exists());
        assert!(mods.join("Good.tmod").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
