//! 已发布版本(Go / Wails 1.0.2)的安装检测与升级迁移。
//!
//! ## 为什么需要
//!
//! 线上已发布的 1.0.2 是 Go 版,装在 `%LOCALAPPDATA%\Programs\TrovePal Tools\`,
//! 主程序名 `TrovePalTools.exe`(无连字符),有自己的卸载注册表项、快捷方式、
//! `trovepal://` 协议键和开机自启 Run 值。Tauri 版装在另一个目录、主程序名是
//! `trovepal-tools.exe`。
//!
//! 两者**共用** `%LOCALAPPDATA%\TrovePalTools\` 数据目录和同名单实例互斥体,所以:
//! - 数据不用迁移(已在共用目录);
//! - 但旧版留着会抢互斥体、在开始菜单留两个图标、卸载项指向旧目录。
//!
//! 因此升级路径分两段:
//! 1. **NSIS 安装器**(主路径,见 `windows/installer.nsh`):安装前静默卸载旧版;
//! 2. **应用内检测**(本模块):覆盖"覆盖安装/便携使用"导致旧版残留的情况,
//!    在关于页给出一次性提示和一键卸载。
//!
//! 数据目录一律不动 —— 旧版卸载不清它,新版本来就读它。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;

const UNINSTALL_ROOT: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";
/// Go 版主程序名:无连字符,与 Tauri 版 `trovepal-tools.exe` 区分
const LEGACY_EXE: &str = "TrovePalTools.exe";
const NEW_EXE: &str = "trovepal-tools.exe";
const LEGACY_RUN_VALUE: &str = "trovepal-tools";
const LEGACY_PROCESS_NAMES: &[&str] = &["TrovePalTools.exe"];
const UNINSTALL_TIMEOUT: Duration = Duration::from_secs(120);

/// 一处旧版安装
#[derive(Debug, Clone, Serialize)]
pub struct LegacyInstall {
    /// 安装目录
    #[serde(rename = "Dir")]
    pub dir: String,
    /// 主程序绝对路径
    #[serde(rename = "Exe")]
    pub exe: String,
    /// 卸载程序路径(空=只有残留目录,没有卸载器)
    #[serde(rename = "Uninstaller")]
    pub uninstaller: String,
    #[serde(rename = "DisplayName")]
    pub display_name: String,
    #[serde(rename = "Version")]
    pub version: String,
    /// 旧版进程当前是否在运行(运行时要先退出才能卸载)
    #[serde(rename = "Running")]
    pub running: bool,
}

/// 直升残留:当前 exe 所在目录 = 旧版(Wails)安装目录 —— 应用内升级把旧 exe
/// 原地覆盖成了新程序。此时不存在「旧应用」可卸载(跑旧卸载器会把整个目录
/// 连正在运行的新程序一起删掉),剩下的只有注册表卸载条目与旧卸载器文件,
/// 单独收集供一键清理。
#[derive(Debug, Clone, Serialize)]
pub struct LegacyResidue {
    /// 旧版安装目录(= 当前程序所在目录)
    #[serde(rename = "Dir")]
    pub dir: String,
    /// 可安全删除的 HKCU 卸载键全路径(HKLM 需管理员,不收集)
    #[serde(rename = "RegKeys")]
    pub reg_keys: Vec<String>,
    /// 旧卸载器文件路径(只删文件本身,绝不执行)
    #[serde(rename = "Uninstaller")]
    pub uninstaller: String,
    #[serde(rename = "DisplayName")]
    pub display_name: String,
    #[serde(rename = "Version")]
    pub version: String,
}

/// 从 `UninstallString` / `DisplayIcon` 里取出 exe 路径(去掉引号与参数)
fn exe_from_command(s: &str) -> Option<PathBuf> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(PathBuf::from(&rest[..end]));
    }
    // 无引号:按第一个 `.exe` 截断(容忍 `C:\a b\x.exe /S` 这种带空格未加引号的写法)
    let lower = s.to_ascii_lowercase();
    let idx = lower.find(".exe")?;
    Some(PathBuf::from(&s[..idx + 4]))
}

/// 判断一项卸载注册表条目是否是「旧版 TrovePal Tools」
fn match_legacy(
    display_name: &str,
    install_location: &str,
    uninstall_string: &str,
) -> Option<PathBuf> {
    if !display_name.to_ascii_lowercase().contains("trovepal") {
        return None;
    }
    // 自己(Tauri 版)的卸载项也要排除:DisplayIcon 指向 trovepal-tools.exe
    if display_name.to_ascii_lowercase().contains("native") {
        return None;
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    if !install_location.trim().is_empty() {
        candidates.push(PathBuf::from(install_location.trim().trim_matches('"')));
    }
    if let Some(p) = exe_from_command(uninstall_string) {
        if let Some(d) = p.parent() {
            candidates.push(d.to_path_buf());
        }
    }

    for c in candidates {
        let exe = c.join(LEGACY_EXE);
        if exe.is_file() {
            return Some(exe);
        }
        // 新版目录(含 trovepal-tools.exe)不是迁移目标
        if c.join(NEW_EXE).is_file() {
            return None;
        }
    }
    None
}

/// 扫描注册表找出全部旧版安装(通常在 0~1 处)
pub fn detect() -> Vec<LegacyInstall> {
    detect_split().0
}

/// 扫描注册表找直升残留(当前 exe 目录 = 旧版安装目录的注册表条目)
pub fn detect_residue() -> Option<LegacyResidue> {
    detect_split().1
}

/// 一次扫描同时产出异处旧版安装与直升残留。注册表全量枚举约 150ms,
/// 两个消费方要同时用,别各扫一遍。
pub fn detect_split() -> (Vec<LegacyInstall>, Option<LegacyResidue>) {
    let mut out: Vec<LegacyInstall> = Vec::new();
    let mut residue: Option<LegacyResidue> = None;
    let roots: [(&str, bool); 2] = [(UNINSTALL_ROOT, true), (UNINSTALL_ROOT, false)]; // (路径, 是否HKCU)

    for (root_path, hkcu) in roots {
        let subs = if hkcu {
            crate::native::enum_hkcu_subkeys(root_path)
        } else {
            crate::native::enum_uninstall_subkeys(root_path)
        };
        for sub in subs {
            let path = format!("{root_path}\\{sub}");
            let (display, location, uninstall_str, version) = if hkcu {
                (
                    crate::native::read_hkcu_string(&path, "DisplayName"),
                    crate::native::read_hkcu_string(&path, "InstallLocation"),
                    crate::native::read_hkcu_string(&path, "UninstallString"),
                    crate::native::read_hkcu_string(&path, "DisplayVersion"),
                )
            } else {
                (
                    crate::native::read_hklm_string(&path, "DisplayName"),
                    crate::native::read_hklm_string(&path, "InstallLocation"),
                    crate::native::read_hklm_string(&path, "UninstallString"),
                    crate::native::read_hklm_string(&path, "DisplayVersion"),
                )
            };

            let Some(exe) = match_legacy(&display, &location, &uninstall_str) else {
                continue;
            };
            let Some(dir) = exe.parent() else { continue };

            // 1.0.x 经「binary 通道」直接更新到新版后,目录里的 TrovePalTools.exe
            // 实际已是新程序,但旧卸载注册表条目还在——那是自己,不是旧版,
            // 绝不能提示卸载(旧卸载器会删整个目录连正在运行的新程序一起删)。
            // 这类条目收集为「直升残留」,走 cleanup_residue 的外科手术式清理。
            if crate::appdata::same_path(dir, &crate::appdata::exe_dir()) {
                note_residue(&mut residue, path, hkcu, dir, &display, &version);
                continue;
            }

            // 同一个目录可能被 HKCU/HKLM 各记一条,去重
            let dir_s = dir.to_string_lossy().to_string();
            if out
                .iter()
                .any(|i| crate::appdata::same_path(Path::new(&i.dir), dir))
            {
                continue;
            }

            out.push(LegacyInstall {
                dir: dir_s,
                exe: exe.to_string_lossy().to_string(),
                uninstaller: dir.join("uninstall.exe").to_string_lossy().to_string(),
                display_name: display,
                version,
                running: false,
            });
        }
    }

    let running = is_legacy_running();
    for i in &mut out {
        i.running = running;
    }
    (out, residue)
}

/// 收集直升残留。只登记 HKCU 键(HKLM 需管理员权限,静默不收);
/// 同一条目在 HKCU/HKLM 各有一条时合并进同一条残留记录。
fn note_residue(
    acc: &mut Option<LegacyResidue>,
    reg_path: String,
    hkcu: bool,
    dir: &Path,
    display_name: &str,
    version: &str,
) {
    let uninstaller = dir.join("uninstall.exe").to_string_lossy().to_string();
    match acc {
        Some(r) => {
            if hkcu && !r.reg_keys.contains(&reg_path) {
                r.reg_keys.push(reg_path);
            }
        }
        None => {
            *acc = Some(LegacyResidue {
                dir: dir.to_string_lossy().to_string(),
                reg_keys: if hkcu { vec![reg_path] } else { Vec::new() },
                uninstaller,
                display_name: display_name.to_string(),
                version: version.to_string(),
            });
        }
    }
}

/// 清理直升残留:删 HKCU 卸载注册表条目 + 旧卸载器文件 + 旧自启 Run 值。
/// **绝不执行旧卸载器**(它会删整个目录,连正在运行的新程序一起删),
/// 也绝不动目录与程序本体 —— 数据目录照旧两版共用,不需要动。
pub fn cleanup_residue(res: &LegacyResidue) -> Result<String, String> {
    let mut errs: Vec<String> = Vec::new();
    for key in &res.reg_keys {
        if let Err(e) = crate::native::delete_hkcu_key(key) {
            errs.push(format!("{key}: {e}"));
        }
    }
    // 旧卸载器文件(在当前程序目录里,不是正在运行的 exe,可删)
    let un = Path::new(&res.uninstaller);
    if un.is_file() {
        if let Err(e) = std::fs::remove_file(un) {
            errs.push(format!("{}: {e}", res.uninstaller));
        }
    }
    // 旧自启 Run 值(新版启动时会按配置重建自己的)
    let _ = crate::native::delete_hkcu_value(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        LEGACY_RUN_VALUE,
    );

    // 回读校验:注册表条目应已消失
    for key in &res.reg_keys {
        if !crate::native::read_hkcu_string(key, "DisplayName").is_empty() {
            errs.push(format!("{key}: 删除后仍可读到"));
        }
    }
    if errs.is_empty() {
        Ok("旧版安装记录已清理".to_string())
    } else {
        Err(format!("部分残留清理失败: {}", errs.join("; ")))
    }
}

/// 旧版进程是否在运行(它抢同名互斥体,也会锁住自己的 exe)
pub fn is_legacy_running() -> bool {
    crate::native::is_running(LEGACY_PROCESS_NAMES)
}

/// 静默卸载一项旧版安装:先结束进程 → 跑卸载器 → 校验目录是否清空。
///
/// 不动 `%LOCALAPPDATA%\TrovePalTools\`:那里是两版共用的配置/语言包/字体/模组档案。
pub fn uninstall(inst: &LegacyInstall) -> Result<String, String> {
    if is_legacy_running() {
        crate::native::kill_processes(LEGACY_PROCESS_NAMES);
        std::thread::sleep(Duration::from_millis(600));
        if is_legacy_running() {
            return Err("旧版仍在运行,无法卸载。请手动退出旧版后重试".to_string());
        }
    }

    let uninstaller = Path::new(&inst.uninstaller);
    if uninstaller.is_file() {
        let mut cmd = std::process::Command::new(uninstaller);
        // NSIS:`/S` 静默;Inno:`/VERYSILENT`。两个都给,不认识的会被忽略。
        cmd.arg("/S")
            .arg("/VERYSILENT")
            .arg("/SUPPRESSMSGBOXES")
            .arg("/NORESTART");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("启动旧版卸载程序失败: {e}"))?;

        // 卸载器常常先复制自己到临时目录再返回父进程立刻退出,
        // 所以不能只等 handle —— 改为轮询"目录是否还在"。
        let _ = child;
        let deadline = Instant::now() + UNINSTALL_TIMEOUT;
        let dir = Path::new(&inst.dir);
        while Instant::now() < deadline {
            let exe_gone = !Path::new(&inst.exe).is_file();
            let dir_gone = !dir.exists();
            if exe_gone && dir_gone {
                break;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    // 卸载器没清干净的残留(常见:更新过的 dll、日志、空目录)
    let dir = Path::new(&inst.dir);
    if dir.exists() {
        let _ = std::fs::remove_dir_all(dir);
    }

    // 顺手清旧版留下的自启项与协议键(两版同名,新版启动时会按配置重建)
    let _ = crate::native::delete_hkcu_value(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        LEGACY_RUN_VALUE,
    );

    if Path::new(&inst.exe).is_file() {
        return Err("旧版程序文件仍在,可能被其它程序占用。请重启电脑后再试".to_string());
    }
    Ok("旧版已卸载".to_string())
}

/// 运行路径是否就是某个旧版安装位置(便携版被直接双击时可能出现)
#[allow(dead_code)]
pub fn running_from_legacy_dir(instances: &[LegacyInstall]) -> bool {
    let Ok(cur) = std::env::current_exe() else {
        return false;
    };
    instances.iter().any(|i| {
        Path::new(&i.dir).exists()
            && cur
                .parent()
                .map(|p| crate::appdata::same_path(p, Path::new(&i.dir)))
                .unwrap_or(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 残留收集:只登记 HKCU 键(HKLM 需管理员,不收),同键去重,
    /// 卸载器路径指向目录内 uninstall.exe。
    #[test]
    fn residue_collects_hkcu_only_and_dedups() {
        let dir = Path::new(r"C:\Programs\TrovePal Tools");
        let mut acc: Option<LegacyResidue> = None;
        let hkcu_key =
            r"Software\Microsoft\Windows\CurrentVersion\Uninstall\TrovePalTools".to_string();

        note_residue(
            &mut acc,
            hkcu_key.clone(),
            true,
            dir,
            "TrovePal Tools",
            "0.0.3",
        );
        // 同一条目 HKCU/HKLM 各记一条 → HKCU 键不重复,HKLM 不入列
        note_residue(
            &mut acc,
            format!("{hkcu_key}"),
            true,
            dir,
            "TrovePal Tools",
            "0.0.3",
        );
        note_residue(
            &mut acc,
            r"Software\...\Uninstall\TrovePalTools".to_string(),
            false,
            dir,
            "TrovePal Tools",
            "0.0.3",
        );

        let r = acc.expect("residue should be recorded");
        assert_eq!(r.reg_keys, vec![hkcu_key]);
        assert!(
            r.uninstaller.ends_with("uninstall.exe"),
            "uninstaller={}",
            r.uninstaller
        );
        assert_eq!(r.version, "0.0.3");
    }

    /// 首条来自 HKLM 时不至于丢记录:结构仍有(dir/uninstaller),
    /// 只是 reg_keys 为空(清理降级为只删卸载器文件与 Run 值)。
    #[test]
    fn residue_from_hklm_only_keeps_record_without_keys() {
        let dir = Path::new(r"C:\Programs\TrovePal Tools");
        let mut acc: Option<LegacyResidue> = None;
        note_residue(
            &mut acc,
            "x".to_string(),
            false,
            dir,
            "TrovePal Tools",
            "1.0.0",
        );
        let r = acc.expect("record kept");
        assert!(r.reg_keys.is_empty());
        assert!(r.uninstaller.ends_with("uninstall.exe"));
    }
}
