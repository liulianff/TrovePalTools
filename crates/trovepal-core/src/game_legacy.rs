//! 旧版 Inno Setup 汉化安装的检测与卸载,以及旧版版本号归一化。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde::Serialize;
#[cfg(windows)]
use winreg::enums::{
    HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
};
#[cfg(windows)]
use winreg::RegKey;

use crate::config::now_compact;

/// 已知的旧版 Inno 安装 AppID
const LEGACY_ISS_APP_IDS: [&str; 3] = [
    "{5E68C665-946E-4C06-AB16-F352FB04FECC}_is1",
    "{30B33831-FF9E-402A-8026-1CD821EF14B9}_is1",
    "{CA1752A8-4698-4662-803F-47DD9C89913C}_is1",
];

const UNINSTALL_ROOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";

/// 游戏自带的原版语言目录(这些不是汉化资产,卸载备份时跳过)
const VANILLA_LANGS: [&str; 7] = ["de", "en", "es", "fr", "hu", "pt-br", "ru"];

/// 能确凿归属旧 Inno 安装的残留文件(安装目录相对路径)。
/// 检测时的 junk_files 与兜底清理共用同一份名单,只删能 positively 归属的。
const RESIDUE_JUNK_FILES: [&str; 4] = [
    "unins000.exe",
    "unins000.dat",
    "unins000.msg",
    r"languages\自动选择中文.exe",
];

/// 一份由旧 Inno Setup 安装器安装的汉化
#[derive(Debug, Clone, Default, Serialize)]
pub struct LegacyISSInstall {
    /// 注册表定位串(用于卸载时重新校验)
    pub id: String,
    #[serde(rename = "displayName")]
    pub display_name: String,
    #[serde(rename = "displayVersion")]
    pub display_version: String,
    #[serde(rename = "installLocation")]
    pub install_location: String,
    #[serde(rename = "uninstallString")]
    pub uninstall_string: String,
    #[serde(rename = "junkFiles")]
    pub junk_files: Vec<String>,
    /// 卸载器已丢失(UninstallString 为空或 exe 不存在)。常见于 Steam
    /// 「验证游戏文件完整性」:unins000.* 不在游戏文件清单里会被 Steam
    /// 删掉,注册表条目却还在 → 检测命中但卸载必失败。此时 UI 走「清除记录」。
    #[serde(rename = "uninstallerMissing")]
    pub uninstaller_missing: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct LegacyUninstallResult {
    #[serde(rename = "backupDir")]
    pub backup_dir: String,
    #[serde(rename = "installLocation")]
    pub install_location: String,
    pub version: String,
    #[serde(rename = "versionRecorded")]
    pub version_recorded: bool,
    #[serde(rename = "restoredFiles")]
    pub restored_files: usize,
    /// true = 卸载器已丢失,未运行旧卸载器,只做了兜底清理(残留文件+注册表条目)
    pub fallback: bool,
}

/// 只取旧版安装器版本字符串末尾的版本号。
/// 旧 ISS 的 DisplayVersion 实测可能是 `Trove汉化 3.5.8`,前面的产品名不能写进版本基线。
pub fn normalize_legacy_version(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let bytes: Vec<char> = s.chars().collect();
    // 左起第一个能一直匹配到字符串末尾的 `\d+(\.\d+)+(-[0-9A-Za-z.]+)?`
    for start in 0..bytes.len() {
        if !bytes[start].is_ascii_digit() {
            continue;
        }
        if let Some(end) = match_version(&bytes, start) {
            if end == bytes.len() {
                return bytes[start..end].iter().collect();
            }
        }
    }
    String::new()
}

/// 从 index 起匹配版本号,返回结束下标
fn match_version(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start;
    // 主版本:至少一位数字
    while i < chars.len() && chars[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    // 至少一段 `.数字`
    let mut groups = 0;
    while i + 1 < chars.len() && chars[i] == '.' && chars[i + 1].is_ascii_digit() {
        i += 1;
        while i < chars.len() && chars[i].is_ascii_digit() {
            i += 1;
        }
        groups += 1;
    }
    if groups == 0 {
        return None;
    }
    // 可选 `-后缀`
    if i < chars.len() && chars[i] == '-' {
        let mut j = i + 1;
        while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '.') {
            j += 1;
        }
        if j > i + 1 {
            i = j;
        }
    }
    Some(i)
}

struct RegRoot {
    path: &'static str,
    tag: &'static str,
    hklm: bool,
    view: u32,
}

/// 扫描卸载注册表,只返回旧版「琉涟风Trove汉化」的 Inno 安装项
#[cfg(not(windows))]
pub fn find_legacy_iss_installs() -> Vec<LegacyISSInstall> {
    Vec::new()
}

/// 扫描卸载注册表,只返回旧版「琉涟风Trove汉化」的 Inno 安装项
#[cfg(windows)]
pub fn find_legacy_iss_installs() -> Vec<LegacyISSInstall> {
    let roots = [
        RegRoot {
            path: UNINSTALL_ROOT,
            tag: "HKLM64",
            hklm: true,
            view: KEY_WOW64_64KEY,
        },
        RegRoot {
            path: UNINSTALL_ROOT,
            tag: "HKLM32",
            hklm: true,
            view: KEY_WOW64_32KEY,
        },
        RegRoot {
            path: UNINSTALL_ROOT,
            tag: "HKCU",
            hklm: false,
            view: 0,
        },
    ];
    let mut seen: Vec<String> = Vec::new();
    let mut out: Vec<LegacyISSInstall> = Vec::new();

    for root in roots {
        let parent = if root.hklm {
            RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey_with_flags(root.path, KEY_READ | root.view)
        } else {
            RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(root.path, KEY_READ)
        };
        let parent = match parent {
            Ok(k) => k,
            Err(_) => continue,
        };
        for name in parent.enum_keys().flatten() {
            let key_path = format!(r"{}\{}", root.path, name);
            let sk = if root.hklm {
                RegKey::predef(HKEY_LOCAL_MACHINE)
                    .open_subkey_with_flags(&key_path, KEY_READ | root.view)
            } else {
                RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(&key_path, KEY_READ)
            };
            let sk = match sk {
                Ok(k) => k,
                Err(_) => continue,
            };
            let display_name: String = sk.get_value("DisplayName").unwrap_or_default();
            let known = LEGACY_ISS_APP_IDS.contains(&name.trim());
            let old_name = display_name.contains("Trove汉化") || display_name.contains("琉涟风");
            if !known && !old_name {
                continue;
            }
            let id = format!("{}|{}", root.tag, key_path);
            if seen.contains(&id) {
                continue;
            }
            seen.push(id.clone());

            let version_raw: String = sk.get_value("DisplayVersion").unwrap_or_default();
            let mut loc: String = sk.get_value("InstallLocation").unwrap_or_default();
            let unins: String = sk.get_value("UninstallString").unwrap_or_default();
            if loc.is_empty() && !unins.is_empty() {
                loc = Path::new(&parse_uninstall_exe(&unins))
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_default();
            }
            let mut junk = Vec::new();
            if !loc.is_empty() {
                for item in RESIDUE_JUNK_FILES {
                    if Path::new(&loc).join(item).exists() {
                        junk.push(item.to_string());
                    }
                }
            }
            let unparsed_exe = parse_uninstall_exe(&unins);
            let uninstaller_missing =
                unparsed_exe.is_empty() || !Path::new(&unparsed_exe).is_file();
            out.push(LegacyISSInstall {
                id,
                display_name,
                display_version: normalize_legacy_version(&version_raw),
                install_location: loc,
                uninstall_string: unins,
                junk_files: junk,
                uninstaller_missing,
            });
        }
    }
    out
}

fn find_legacy_iss_by_id(id: &str) -> Option<LegacyISSInstall> {
    find_legacy_iss_installs().into_iter().find(|i| i.id == id)
}

/// 从 UninstallString 里取出 exe 路径(可能带引号与参数)
fn parse_uninstall_exe(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some(rest) = s.strip_prefix('"') {
        return match rest.find('"') {
            Some(end) => rest[..end].to_string(),
            None => s.to_string(),
        };
    }
    match s.find([' ', '\t']) {
        Some(i) => s[..i].to_string(),
        None => s.to_string(),
    }
}

/// 调用旧安装器自己的卸载程序(静默)。卸载前备份旧安装 `languages\` 下全部
/// 非原版语言目录(汉化包,原版只有 de/en/es/fr/hu/pt-br/ru),卸载后原位恢复——
/// 旧安装器会删掉它装过的语言文件,不备份 = 语言直接丢失(用户实测)。
pub fn uninstall_legacy_iss(id: &str, backup_root: &Path) -> Result<LegacyUninstallResult, String> {
    let mut result = LegacyUninstallResult::default();
    let it = find_legacy_iss_by_id(id).ok_or("未找到旧版安装项")?;
    result.install_location = it.install_location.clone();
    result.version = normalize_legacy_version(&it.display_version);
    let exe = parse_uninstall_exe(&it.uninstall_string);
    if exe.is_empty() || !Path::new(&exe).is_file() {
        // 卸载器已丢失(常见于 Steam 校验游戏文件:unins000.* 不在游戏清单里会被
        // Steam 删掉,注册表条目却还在)——原来直接报错死路。兜底做外科手术式清理:
        // 只删残留文件与注册表条目,不跑卸载器、不动 languages(正常卸载路径备份后
        // 原位恢复,净效果就是汉化保留,兜底保持同一语义)。版本号已在删除前读出,
        // 上层照常记录基线。三个入口(主页横幅/更新前确认/安装器前置卸载)都收敛到这里。
        clear_iss_residue(&it)?;
        result.fallback = true;
        return Ok(result);
    }

    // 1. 备份 languages\ 下全部非原版语言目录(汉化包装在 Chinese-* / zh-Hans 等)
    let langs_root = Path::new(&it.install_location).join("languages");
    let mut has_langs = langs_root.is_dir();
    let mut backup_dir = PathBuf::new();
    let mut copied = 0usize;
    if has_langs {
        backup_dir = backup_root.join(format!(
            "{}-{}",
            now_compact(),
            legacy_safe_name(&it.display_name)
        ));
        for entry in fs::read_dir(&langs_root).map_err(|e| format!("读取语言目录失败: {e}"))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if VANILLA_LANGS.contains(&name.as_str()) {
                continue; // 原版语言目录不是汉化资产
            }
            copied += copy_tree(&path, &backup_dir.join("languages").join(&name))
                .map_err(|e| format!("备份汉化文件失败: {e}"))?;
        }
        if copied > 0 {
            result.backup_dir = backup_dir.to_string_lossy().to_string();
            result.restored_files = copied;
        } else {
            has_langs = false; // 没有可备份的汉化目录
            let _ = fs::remove_dir_all(&backup_dir);
            backup_dir = PathBuf::new();
        }
    }

    // 2. 调用旧安装器卸载(最长 120 秒)
    let mut child = Command::new(&exe)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
        .current_dir(Path::new(&exe).parent().unwrap_or(Path::new(".")))
        .spawn()
        .map_err(|e| format!("启动卸载程序失败: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut timed_out = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    timed_out = true;
                    let _ = child.kill();
                    break;
                }
                sleep(Duration::from_millis(200));
            }
            Err(_) => break,
        }
    }

    // 3. 只要成功备份过,就原位恢复全部汉化语言目录
    if has_langs {
        let backup_langs = backup_dir.join("languages");
        for entry in fs::read_dir(&backup_langs).map_err(|e| format!("读取备份目录失败: {e}"))?
        {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            copy_tree(&entry.path(), &langs_root.join(name))
                .map_err(|e| format!("恢复汉化文件失败(备份在 {}): {}", backup_dir.display(), e))?;
        }
        if fs::remove_dir_all(&backup_dir).is_ok() {
            result.backup_dir = String::new();
            let _ = fs::remove_dir(backup_root);
        }
    }
    if timed_out {
        return Err(format!("卸载超时(备份在 {})", result.backup_dir));
    }

    // 4. 清理卸载器自带的已知残留
    if !it.install_location.is_empty() {
        for junk in ["unins000.exe", "unins000.dat", "unins000.msg"] {
            let _ = fs::remove_file(Path::new(&it.install_location).join(junk));
        }
    }
    Ok(result)
}

/// 兜底清理(卸载器丢失时):删 [`RESIDUE_JUNK_FILES`] 里现存的残留文件 + 删旧版
/// 卸载注册表条目。绝不跑卸载器、绝不碰 languages 目录。HKCU/HKLM 直接删
/// (应用本身以管理员运行时 HKLM 也能直接删);HKLM 无权限时经 UAC 拉起
/// `reg.exe delete ... /f`,UAC 被取消则报错返回。最后回读校验条目确实消失。
#[cfg(not(windows))]
fn clear_iss_residue(_it: &LegacyISSInstall) -> Result<(), String> {
    Err("legacy installer cleanup is only supported on Windows".to_string())
}

#[cfg(windows)]
fn clear_iss_residue(it: &LegacyISSInstall) -> Result<(), String> {
    let mut errs: Vec<String> = Vec::new();

    // 1. 残留文件(只删固定名单内现存者;被占用删不掉记错不致命,注册表才是关键)
    if !it.install_location.is_empty() {
        for junk in RESIDUE_JUNK_FILES {
            let p = Path::new(&it.install_location).join(junk);
            if p.is_file() {
                if let Err(e) = fs::remove_file(&p) {
                    errs.push(format!("{}: {e}", p.display()));
                }
            }
        }
    }

    // 2. 注册表卸载条目(id 形如 "HKLM64|SOFTWARE\...\Uninstall\{...}_is1")
    let Some((tag, key_path)) = it.id.split_once('|') else {
        return Err(format!("旧版安装项 id 非法: {}", it.id));
    };
    match tag {
        "HKCU" => {
            if let Err(e) = RegKey::predef(HKEY_CURRENT_USER).delete_subkey_all(key_path) {
                if e.kind() != io::ErrorKind::NotFound {
                    errs.push(format!("{key_path}: {e}"));
                }
            }
        }
        "HKLM64" | "HKLM32" => {
            if let Err(e) = delete_hklm_uninstall_key(tag, key_path) {
                errs.push(e);
            }
        }
        _ => errs.push(format!("未知注册表根: {tag}")),
    }

    // 3. 回读校验:再扫一遍注册表,该 id 应已消失
    if errs.is_empty() && find_legacy_iss_by_id(&it.id).is_some() {
        errs.push(format!("{}: 清理后仍能检测到旧版条目", it.id));
    }
    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs.join("; "))
    }
}

/// 删 HKLM 下的旧版卸载条目。HKLM32 视图的键物理上在 WOW6432Node 下
/// (`delete_subkey_all` 无视图参数,直接用物理路径);无权限时走 UAC 的 reg.exe。
#[cfg(windows)]
fn delete_hklm_uninstall_key(tag: &str, key_path: &str) -> Result<(), String> {
    // 物理路径:64 位视图原样;32 位视图在 WOW6432Node 下
    let phys_key_path = if tag == "HKLM32" {
        key_path.replacen(r"SOFTWARE\Microsoft", r"SOFTWARE\WOW6432Node\Microsoft", 1)
    } else {
        key_path.to_string()
    };
    let reg_arg_path = format!(r"HKLM\{phys_key_path}");

    // 先试直接删(管理员运行时不弹 UAC)
    match RegKey::predef(HKEY_LOCAL_MACHINE).delete_subkey_all(&phys_key_path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {} // 其余(通常 ERROR_ACCESS_DENIED)走提权
    }
    // 经 UAC 删除;/f 免确认(reg delete 整树递归删)
    match crate::native::runas_wait(
        Path::new("reg.exe"),
        &format!(r#"delete "{reg_arg_path}" /f"#),
    ) {
        Ok(0) => Ok(()),
        Ok(code) => Err(format!(
            "{reg_arg_path}: 提权删除失败(reg.exe 退出码 {code})"
        )),
        Err(crate::native::RunAsError::Cancelled) => {
            Err("已取消 UAC 提权,未清除注册表条目".to_string())
        }
        Err(crate::native::RunAsError::Failed(e)) => Err(format!("提权删除失败: {e}")),
    }
}

fn legacy_safe_name(s: &str) -> String {
    let mut out: String = s
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if out.len() > 40 {
        out.truncate(40);
    }
    if out.is_empty() {
        out = "legacy".to_string();
    }
    out
}

/// 复制整棵目录,返回复制文件数
pub fn copy_tree(src: &Path, dst: &Path) -> io::Result<usize> {
    let mut count = 0usize;
    copy_tree_inner(src, dst, &mut count)?;
    Ok(count)
}

fn copy_tree_inner(src: &Path, dst: &Path, count: &mut usize) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_tree_inner(&path, &target, count)?;
        } else {
            fs::copy(&path, &target)?;
            *count += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use winreg::enums::KEY_READ;

    /// 兜底清理 E2E(合成注册表项,不碰任何真实旧版条目):
    /// HKCU 建一条 DisplayName 含「Trove汉化」的条目,UninstallString 指向不存在的
    /// exe(= Steam 校验删掉 unins000.* 的场景),安装目录里放残留文件
    /// languages\自动选择中文.exe 与一个汉化语言目录。走 uninstall_legacy_iss 应
    /// fallback=true:残留文件被删、注册表条目消失、languages 原样保留。
    #[test]
    fn fallback_cleanup_when_uninstaller_missing() {
        let key_name = "{A1B2C3D4-5E6F-4A1B-8C2D-000000000001}_is1";
        let key_path = format!(r"{UNINSTALL_ROOT}\{key_name}");
        let root = std::env::temp_dir().join(format!(
            "trovepal-legacy-fallback-test-{}",
            std::process::id()
        ));
        let langs = root.join("languages");
        fs::create_dir_all(&langs).unwrap();
        fs::write(langs.join("自动选择中文.exe"), b"x").unwrap();
        fs::create_dir_all(langs.join("zh-Hans")).unwrap();
        fs::write(langs.join("zh-Hans").join("keep.binfab"), b"keep").unwrap();

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let _ = hkcu.delete_subkey_all(&key_path); // 先清可能残留的旧测试键
        let (k, _) = hkcu.create_subkey(&key_path).unwrap();
        k.set_value("DisplayName", &"Trove汉化兜底E2E").unwrap();
        k.set_value("DisplayVersion", &"3.5.7").unwrap();
        k.set_value("InstallLocation", &root.to_string_lossy().to_string())
            .unwrap();
        k.set_value(
            "UninstallString",
            &format!("\"{}\"", root.join("unins000.exe").to_string_lossy()),
        )
        .unwrap();

        let id = format!("HKCU|{key_path}");
        let found = find_legacy_iss_by_id(&id).expect("合成条目应被检测到");
        assert!(found.uninstaller_missing, "卸载器不存在时应标记 missing");

        let backup_root = root.parent().unwrap().join("legacy-backups");
        let res = uninstall_legacy_iss(&id, &backup_root).expect("兜底清理应成功");
        assert!(res.fallback);
        assert_eq!(res.version, "3.5.7");

        assert!(!langs.join("自动选择中文.exe").is_file(), "残留文件应被删");
        assert!(
            langs.join("zh-Hans").join("keep.binfab").is_file(),
            "汉化语言文件必须保留"
        );
        assert!(
            hkcu.open_subkey_with_flags(&key_path, KEY_READ).is_err(),
            "注册表条目应已消失"
        );

        // 收尾(断言失败也要尽量清理)
        let _ = fs::remove_dir_all(&root);
        let _ = hkcu.delete_subkey_all(&key_path);
    }
}
