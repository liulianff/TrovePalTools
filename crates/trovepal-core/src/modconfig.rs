//! 模组配置文件 = `%APPDATA%\Trove\ModCfgs\<模组文件名>.cfg`(文件名与 tmod 一一对应)。
//!
//! 编辑限制:超过 512KB 只返回前 64KB 预览并禁止保存,避免把数 MB 的
//! 运行期缓存一次性塞进 WebView;大文件走系统默认程序打开。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::now_compact;
use crate::game;
use crate::native;

/// 可编辑上限 512KB
const MAX_MOD_CFG_EDITABLE: u64 = 512 << 10;
/// 预览上限 64KB
const MAX_MOD_CFG_PREVIEW: usize = 64 << 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModConfigInfo {
    pub file_name: String,
    pub path: String,
    pub exists: bool,
    pub size: i64,
    pub modified: String,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModCfgBackup {
    pub id: String,
    pub size: i64,
    pub created_at: String,
}

/// 合法的模组配置 base name(不含 `.cfg`)
pub fn valid_cfg_base_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.contains(['<', '>', ':', '"', '/', '\\', '|', '?', '*']) || name.contains('\0') {
        return false;
    }
    !name.ends_with('.') && !name.ends_with(' ')
}

/// 校验目标/模组并返回 cfg 绝对路径(只允许已安装 tmod 的配置)
pub fn resolve_cfg_path(mods_dir: &Path, file_name: &str) -> Result<PathBuf, String> {
    let name = file_name.trim();
    if !valid_cfg_base_name(name) {
        return Err("非法模组文件名".to_string());
    }
    let mod_file = mods_dir.join("mods").join(format!("{name}.tmod"));
    match std::fs::metadata(&mod_file) {
        Ok(m) if !m.is_dir() => {}
        _ => return Err(format!("模组文件不存在: {name}")),
    }
    let cfg_dir = game::mod_cfgs_dir().ok_or("无法定位 %APPDATA%\\Trove\\ModCfgs")?;
    Ok(cfg_dir.join(format!("{name}.cfg")))
}

/// 读取模组配置(不存在不是错误,由前端提示尚未生成)
pub fn get(mods_dir: &Path, file_name: &str) -> Result<ModConfigInfo, String> {
    let cfg_path = resolve_cfg_path(mods_dir, file_name)?;
    let mut info = ModConfigInfo {
        file_name: cfg_path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default(),
        path: cfg_path.to_string_lossy().to_string(),
        exists: false,
        size: 0,
        modified: String::new(),
        content: String::new(),
        truncated: false,
    };
    let md = match std::fs::metadata(&cfg_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(info),
        Err(e) => return Err(format!("读取配置失败: {e}")),
    };
    if md.is_dir() {
        return Err("配置路径是目录".to_string());
    }
    info.exists = true;
    info.size = md.len() as i64;
    if let Ok(modified) = md.modified() {
        info.modified = chrono::DateTime::<chrono::Local>::from(modified)
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
    }

    if md.len() > MAX_MOD_CFG_EDITABLE {
        use std::io::Read;
        let mut f = std::fs::File::open(&cfg_path).map_err(|e| format!("读取配置失败: {e}"))?;
        let mut buf = vec![0u8; MAX_MOD_CFG_PREVIEW];
        let n = f.read(&mut buf).unwrap_or(0);
        info.content = String::from_utf8_lossy(&buf[..n]).to_string();
        info.truncated = true;
        return Ok(info);
    }
    let data = std::fs::read(&cfg_path).map_err(|e| format!("读取配置失败: {e}"))?;
    info.content = String::from_utf8_lossy(&data).to_string();
    Ok(info)
}

/// 写回配置(仅允许已有配置;文件太大时拒绝)
pub fn save(mods_dir: &Path, file_name: &str, content: &str) -> Result<(), String> {
    let cfg_path = resolve_cfg_path(mods_dir, file_name)?;
    match std::fs::metadata(&cfg_path) {
        Ok(m) if !m.is_dir() => {}
        _ => return Err("配置文件不存在，请先在游戏内生成".to_string()),
    }
    if content.len() as u64 > MAX_MOD_CFG_EDITABLE {
        return Err(format!(
            "配置过大（{} 字节），请用系统默认程序编辑",
            content.len()
        ));
    }
    std::fs::write(&cfg_path, content).map_err(|e| format!("保存配置失败: {e}"))
}

/// 用系统默认程序打开配置(大配置/复杂内容走外部编辑器)
pub fn open_file(mods_dir: &Path, file_name: &str) -> Result<(), String> {
    let cfg_path = resolve_cfg_path(mods_dir, file_name)?;
    if !cfg_path.exists() {
        return Err("配置文件不存在".to_string());
    }
    native::open_with_default(&cfg_path).map_err(|e| format!("打开配置失败: {e}"))
}

/// 备份目录(放在应用数据目录,不污染游戏 ModCfgs 目录)
fn backup_dir(file_name: &str) -> Result<PathBuf, String> {
    let root = crate::appdata::ensure().map_err(|e| e.to_string())?;
    Ok(root.join("modcfg-backups").join(file_name))
}

/// 新建一个空配置(仅在不存在时;只有含 `.swf` 的模组才允许)
pub fn create(mods_dir: &Path, file_name: &str) -> Result<(), String> {
    let name = file_name.trim().to_string();
    let cfg_path = resolve_cfg_path(mods_dir, &name)?;
    let header = crate::tmod::read_header(&mods_dir.join("mods").join(format!("{name}.tmod")))
        .map_err(|e| format!("读取模组文件失败: {e}"))?;
    let has_swf = header
        .files
        .iter()
        .any(|f| f.path.to_lowercase().ends_with(".swf"));
    if !has_swf {
        return Err("该模组不包含 SWF 文件，无法创建配置".to_string());
    }
    match std::fs::metadata(&cfg_path) {
        Ok(_) => return Err("配置文件已存在".to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("检查配置失败: {e}")),
    }
    if let Some(parent) = cfg_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    std::fs::write(&cfg_path, b"").map_err(|e| format!("新建配置失败: {e}"))
}

/// 删除配置(由前端二次确认)
pub fn delete(mods_dir: &Path, file_name: &str) -> Result<(), String> {
    let cfg_path = resolve_cfg_path(mods_dir, file_name)?;
    match std::fs::remove_file(&cfg_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("配置文件不存在".to_string()),
        Err(e) => Err(format!("删除配置失败: {e}")),
    }
}

/// 手动备份当前配置
pub fn backup(mods_dir: &Path, file_name: &str) -> Result<ModCfgBackup, String> {
    let cfg_path = resolve_cfg_path(mods_dir, file_name)?;
    let data = std::fs::read(&cfg_path).map_err(|e| format!("读取配置失败: {e}"))?;
    let dir = backup_dir(file_name)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败: {e}"))?;
    let mut id = format!("{}.cfg", now_compact());
    for i in 1..1000 {
        if !dir.join(&id).exists() {
            break;
        }
        id = format!("{}-{i}.cfg", now_compact());
    }
    std::fs::write(dir.join(&id), &data).map_err(|e| format!("写入备份失败: {e}"))?;
    let size = std::fs::metadata(dir.join(&id))
        .map(|m| m.len() as i64)
        .unwrap_or(data.len() as i64);
    Ok(ModCfgBackup {
        id,
        size,
        created_at: crate::config::now_stamp(),
    })
}

/// 备份一份给定的配置内容(导入覆盖前用;不要求对应 tmod 存在)。
/// 走同一条 modcfg-backups 备份链,可在模组配置编辑器里恢复。
pub fn backup_content(file_base: &str, current: &[u8]) -> Result<ModCfgBackup, String> {
    if !valid_cfg_base_name(file_base) {
        return Err("非法模组文件名".to_string());
    }
    let dir = backup_dir(file_base)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败: {e}"))?;
    let mut id = format!("{}.cfg", now_compact());
    for i in 1..1000 {
        if !dir.join(&id).exists() {
            break;
        }
        id = format!("{}-{i}.cfg", now_compact());
    }
    std::fs::write(dir.join(&id), current).map_err(|e| format!("写入备份失败: {e}"))?;
    let size = std::fs::metadata(dir.join(&id))
        .map(|m| m.len() as i64)
        .unwrap_or(current.len() as i64);
    Ok(ModCfgBackup {
        id,
        size,
        created_at: crate::config::now_stamp(),
    })
}

/// 列出某模组配置的历史备份(最新在前)
pub fn list_backups(mods_dir: &Path, file_name: &str) -> Result<Vec<ModCfgBackup>, String> {
    resolve_cfg_path(mods_dir, file_name)?;
    let dir = backup_dir(file_name)?;
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("读取备份目录失败: {e}")),
    };
    let mut out: Vec<ModCfgBackup> = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        if p.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if !name.to_lowercase().ends_with(".cfg") {
            continue;
        }
        let md = match ent.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let created = md
            .modified()
            .map(|m| {
                chrono::DateTime::<chrono::Local>::from(m)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        out.push(ModCfgBackup {
            id: name,
            size: md.len() as i64,
            created_at: created,
        });
    }
    out.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    out.truncate(100);
    Ok(out)
}

fn valid_backup_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains(['/', '\\'])
        && !id.contains("..")
        && id.to_lowercase().ends_with(".cfg")
}

/// 用备份覆盖当前配置(配置不存在时创建)
pub fn restore_backup(mods_dir: &Path, file_name: &str, backup_id: &str) -> Result<(), String> {
    if !valid_backup_id(backup_id) {
        return Err("非法备份文件名".to_string());
    }
    let cfg_path = resolve_cfg_path(mods_dir, file_name)?;
    let dir = backup_dir(file_name)?;
    let data = std::fs::read(dir.join(backup_id)).map_err(|e| format!("读取备份失败: {e}"))?;
    if let Some(parent) = cfg_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    std::fs::write(&cfg_path, data).map_err(|e| format!("恢复备份失败: {e}"))
}

/// 删除某个历史备份
pub fn delete_backup(mods_dir: &Path, file_name: &str, backup_id: &str) -> Result<(), String> {
    if !valid_backup_id(backup_id) {
        return Err("非法备份文件名".to_string());
    }
    resolve_cfg_path(mods_dir, file_name)?;
    let dir = backup_dir(file_name)?;
    match std::fs::remove_file(dir.join(backup_id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err("备份不存在".to_string()),
        Err(e) => Err(format!("删除备份失败: {e}")),
    }
}
