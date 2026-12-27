//! 游戏侧资源管理:语言文件夹扫描/切换(`Trove.cfg`)与模组启禁档案读写。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::eq_fold;
use crate::game_tfa;
use crate::i18n;

/// `%APPDATA%\Trove\Trove.cfg`(游戏显示语言配置)
pub fn trove_cfg_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("Trove").join("Trove.cfg"))
}

/// 模组配置文件目录 `%APPDATA%\Trove\ModCfgs`
pub fn mod_cfgs_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    if base.is_empty() {
        return None;
    }
    Some(PathBuf::from(base).join("Trove").join("ModCfgs"))
}

/// `Trove.cfg` 是否已存在
pub fn trove_cfg_exists() -> bool {
    trove_cfg_path().map(|p| p.is_file()).unwrap_or(false)
}

/// 游戏语言根目录(如 `...\Trove\Live\languages`)
pub fn languages_dir(game_dir: &str) -> PathBuf {
    Path::new(game_dir).join("languages")
}

/// 语言目录
pub fn language_dir(game_dir: &str, language: &str) -> PathBuf {
    languages_dir(game_dir).join(language)
}

#[derive(Debug, Clone, Serialize)]
pub struct LangInfo {
    pub name: String,
    #[serde(rename = "displayName", skip_serializing_if = "String::is_empty")]
    pub display_name: String,
    /// 目录内无任何文件 → 游戏无法以它启动
    pub empty: bool,
    /// `Trove.cfg` 当前指向
    pub current: bool,
}

/// 读语言包内 `langid.binfab` 的 `$LanguageName`;读不到返回空串。
/// 语言包通常把它打进 `archive*.tfa`,旧目录也可能直接落盘,两种形态依次尝试。
fn language_name_in_lang_id(lang_dir: &Path) -> String {
    if let Ok(data) = fs::read(lang_dir.join("langid.binfab")) {
        let name = crate::game_binfab::language_name_from_lang_id(&data);
        if !name.is_empty() {
            return name;
        }
    }
    if let Ok(data) = game_tfa::extract_from_tfa(lang_dir, "langid.binfab") {
        if let Some(data) = data {
            return crate::game_binfab::language_name_from_lang_id(&data);
        }
    }
    String::new()
}

/// 去掉尾部的非 ASCII 字符与空白。
/// 语言包的 `$LanguageName` 可能带中文后缀(实测 `Chinese-3.4.9-PTS版`),
/// 而版本号本身只含 ASCII。
fn strip_trailing_non_ascii(s: &str) -> String {
    let mut out = s.to_string();
    while let Some(c) = out.chars().last() {
        if (c as u32) > 127 || c.is_whitespace() {
            out.pop();
        } else {
            break;
        }
    }
    out
}

/// 识别已安装语言包的版本号(`Chinese-3.5.9` → `3.5.9`)
pub fn installed_language_version(game_dir: &str, language: &str) -> String {
    if game_dir.is_empty() || language.is_empty() {
        return String::new();
    }
    let dir = language_dir(game_dir, language);
    crate::game_legacy::normalize_legacy_version(&strip_trailing_non_ascii(
        &language_name_in_lang_id(&dir),
    ))
}

/// 扫描 `languages/` 下的语言文件夹,并对照 `Trove.cfg` 标出当前激活项。
pub fn scan_languages(game_dir: &str) -> Result<Vec<LangInfo>, String> {
    let root = languages_dir(game_dir);
    let entries =
        fs::read_dir(&root).map_err(|e| format!("无法读取语言目录 {}: {}", root.display(), e))?;
    let current = active_language().unwrap_or_default();
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let dir = entry.path();
        let empty = match fs::read_dir(&dir) {
            Ok(files) => !files.flatten().any(|f| !f.path().is_dir()),
            Err(_) => true,
        };
        out.push(LangInfo {
            display_name: language_name_in_lang_id(&dir),
            current: name == current,
            empty,
            name,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// 读 `Trove.cfg` `[Display] Language=` 的值;读不到返回空串。
pub fn active_language() -> Result<String, String> {
    let path = trove_cfg_path().ok_or_else(|| "APPDATA 不可用".to_string())?;
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        // cfg 不存在 = 游戏从未以配置运行,不算错误
        Err(_) => return Ok(String::new()),
    };
    let mut in_display = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            in_display = eq_fold(line.trim_matches(['[', ']']), "Display");
            continue;
        }
        if !in_display {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if eq_fold(k.trim(), "Language") {
                return Ok(v.trim().to_string());
            }
        }
    }
    Ok(String::new())
}

/// 修改 `Trove.cfg` `[Display] Language=<name>`;保持其余内容逐行不变。
pub fn set_language(name: &str) -> Result<(), String> {
    let path = trove_cfg_path().ok_or_else(|| "APPDATA 不可用".to_string())?;
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("找不到 {}(先启动一次游戏让它生成): {}", path.display(), e))?;

    let mut out = String::with_capacity(text.len() + 32);
    let mut in_display = false;
    let mut done = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_display = eq_fold(trimmed.trim_matches(['[', ']']), "Display");
            out.push_str(line);
            out.push_str("\r\n");
            continue;
        }
        if in_display && !done {
            if let Some((k, _)) = line.split_once('=') {
                if eq_fold(k.trim(), "Language") {
                    out.push_str(&format!("Language = {name}\r\n"));
                    done = true;
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    if !done {
        return Err("Trove.cfg 中未找到 [Display] Language 条目".to_string());
    }
    fs::write(&path, out).map_err(|e| e.to_string())
}

/// 删除语言文件夹(仅允许空文件夹,防误删汉化数据)。
pub fn delete_empty_language(game_dir: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains("..") || name.contains(['/', '\\']) {
        return Err("非法语言名".to_string());
    }
    let dir = language_dir(game_dir, name);
    let entries = fs::read_dir(&dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            return Err(format!("{name} 不是空文件夹,拒绝删除(请先手动确认内容)"));
        }
    }
    fs::remove_dir(&dir).map_err(|e| e.to_string())
}

/// 确保游戏语言目录存在(首次安装前)
pub fn ensure_language_dir(game_dir: &str, language: &str) -> std::io::Result<()> {
    fs::create_dir_all(language_dir(game_dir, language))
}

// ===================== Trove.cfg [Mods] DisabledMods =====================

/// 读 `Trove.cfg` `[Mods] DisabledMods`(键 = 模组文件名,值 = 作者)
pub fn disabled_mods() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let path = match trove_cfg_path() {
        Some(p) => p,
        None => return map,
    };
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(_) => return map,
    };
    let mut in_mods = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_mods = eq_fold(line.trim_matches(['[', ']']), "Mods");
            continue;
        }
        if !in_mods {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if eq_fold(k.trim(), "DisabledMods") {
                parse_disabled_mods(v, &mut map);
            }
        }
    }
    map
}

/// 解析 DisabledMods 值(`Trove-<名>-<作者>` 竖线分隔)
pub fn parse_disabled_mods(val: &str, map: &mut HashMap<String, String>) {
    for entry in val.split('|') {
        let mut e = entry.trim();
        if e.is_empty() {
            continue;
        }
        if let Some(rest) = e.strip_prefix("Trove-") {
            e = rest;
        }
        match e.rfind('-') {
            Some(i) if i > 0 => {
                map.insert(e[..i].trim().to_string(), e[i + 1..].trim().to_string());
            }
            _ => {
                map.insert(e.to_string(), "Unknown".to_string());
            }
        }
    }
}

/// 重写 `Trove.cfg` `[Mods] DisabledMods` 行(其余行原样保留);
/// `[Mods]` 段不存在则文末追加,段内无该键则插到段头之后。
pub fn set_disabled_mods(map: &HashMap<String, String>) -> Result<(), String> {
    let path = trove_cfg_path().ok_or_else(|| "APPDATA 不可用".to_string())?;
    let lines: Vec<String> = match fs::read_to_string(&path) {
        Ok(t) => t.lines().map(|s| s.to_string()).collect(),
        Err(e) => {
            if path.exists() {
                return Err(format!("读取 {} 失败: {}", path.display(), e));
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
            }
            Vec::new()
        }
    };

    let value = serialize_disabled_mods(map);
    if lines.is_empty() {
        return fs::write(&path, format!("[Mods]\r\nDisabledMods = {value}\r\n"))
            .map_err(|e| e.to_string());
    }

    let mut out = String::new();
    let mut in_mods = false;
    let mut done = false;
    let mut mod_section: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_mods = eq_fold(trimmed.trim_matches(['[', ']']), "Mods");
            if in_mods {
                mod_section = Some(i);
            }
        }
        if in_mods && !done {
            if let Some((k, _)) = line.split_once('=') {
                if eq_fold(k.trim(), "DisabledMods") {
                    out.push_str(&format!("DisabledMods = {value}\r\n"));
                    done = true;
                    continue;
                }
            }
        }
        out.push_str(line);
        out.push_str("\r\n");
    }

    if !done {
        match mod_section {
            Some(idx) => {
                let mut out2 = String::new();
                for (i, line) in lines.iter().enumerate() {
                    out2.push_str(line);
                    out2.push_str("\r\n");
                    if i == idx {
                        out2.push_str(&format!("DisabledMods = {value}\r\n"));
                    }
                }
                out = out2;
            }
            None => {
                out.push_str(&format!("[Mods]\r\nDisabledMods = {value}\r\n"));
            }
        }
    }
    fs::write(&path, out).map_err(|e| e.to_string())
}

/// 序列化禁用表(键排序保证确定性;与 `Trove.cfg` 值格式一致)
pub fn serialize_disabled_mods(map: &HashMap<String, String>) -> String {
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort();
    let mut parts = Vec::with_capacity(keys.len());
    for k in keys {
        let author = map.get(k).map(String::as_str).unwrap_or("");
        let author = if author.is_empty() { "Unknown" } else { author };
        parts.push(format!("Trove-{k}-{author}"));
    }
    parts.join("|")
}

/// 目标 id 的显示名(供错误文案复用)
#[allow(dead_code)]
pub fn target_label(id: &str) -> String {
    i18n::target_label(id)
}
