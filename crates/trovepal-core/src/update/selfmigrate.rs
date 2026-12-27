//! 首跑自迁移(直升归位):应用内直升把 gpui exe 原地替换进旧 Wails 目录后,
//! 首次运行检测到「旧卸载条目 + 自己就在旧目录」(`legacy_migrate::detect_residue`),
//! 自动下载 Setup 静默安装到标准位置,终态=正规安装(标准目录 + 正规卸载项),
//! 旧目录与旧条目由安装器清理。下载/安装任一步失败 → 放弃迁移,回退到
//! 「清理残留」弹窗路径(`legacy_migrate::cleanup_residue`)。
//!
//! 编排跨三个进程:
//! ```text
//!   迁移发起进程(旧目录 gpui,运行中)
//!     ├─ GET /api/public/app/latest → installer.version 必须 == APP_VERSION
//!     ├─ GET /api/public/app/download → %TEMP%\trovepal-migrate-<pid>.exe(sha256 校验)
//!     ├─ 复制自身 → %TEMP%(update_helper::stage_self_copy)
//!     ├─ spawn 副本 --migrate-helper --setup <Setup路径> --old-exe <当前exe>
//!     └─ 退出(设置已写过,由 Setup 的 KillInstances 兜底)
//!             ↓
//!   迁移辅助进程(%TEMP% 副本,不锁任何安装目录)
//!     ├─ spawn Setup /S(静默)
//!     ├─ 等 Setup 退出(内部会杀旧实例 → 静默卸载旧 wails → 装标准目录)
//!     ├─ 读注册表 Gpui InstallLocation → 拉起新装的正式版
//!     └─ 拉不起来(安装失败)→ 回拉旧目录 exe 保底 → 退出
//! ```

use std::path::{Path, PathBuf};
use std::process::Command;

/// gpui 正式安装的主程序名(NSIS PRODUCT_EXE,helper 拉起新版用)
const NEW_EXE_NAME: &str = "TrovePal Tools.exe";
/// gpui 正式安装的卸载注册表键(NSIS REG_UNINST)
const REG_UNINST_NEW: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Uninstall\TrovePalToolsGpui";
/// Setup 最长等待(6MB LZMA 解压安装是秒级,10 分钟纯兜底)
const SETUP_WAIT_MS: u32 = 600_000;

/// 命令行标志:出现即进入迁移辅助进程模式,绝不初始化 GUI
pub const MIGRATE_FLAG: &str = "--migrate-helper";

#[derive(Debug, Clone)]
pub struct MigrateArgs {
    /// 要静默运行的 Setup
    pub setup: PathBuf,
    /// 安装失败时回拉保底的旧 exe(迁移发起进程所在目录的那份)
    pub old_exe: PathBuf,
}

fn arg_value(argv: &[String], key: &str) -> Option<String> {
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        if a == key {
            return it.next().cloned();
        }
        if let Some(rest) = a.strip_prefix(&format!("{key}=")) {
            return Some(rest.to_string());
        }
    }
    None
}

/// 解析命令行(纯函数,可测)。非迁移辅助进程返回 None。
/// 参数缺失也返回 None —— 宁可当普通启动,不要卡死在残缺的迁移流程里。
pub fn migrate_args_from(argv: &[String]) -> Option<MigrateArgs> {
    if !argv.iter().any(|a| a == MIGRATE_FLAG) {
        return None;
    }
    Some(MigrateArgs {
        setup: PathBuf::from(arg_value(argv, "--setup")?),
        old_exe: PathBuf::from(arg_value(argv, "--old-exe")?),
    })
}

pub fn parse_migrate_args() -> Option<MigrateArgs> {
    migrate_args_from(&std::env::args().collect::<Vec<_>>())
}

/// 入口:跑 Setup → 拉起新版(失败回拉旧版)→ 退出进程。
pub fn run_helper(args: &MigrateArgs) -> ! {
    let code = migrate_execute(args);
    std::process::exit(code);
}

fn migrate_execute(args: &MigrateArgs) -> i32 {
    // 1) 静默安装。Setup 的 .onInit 会杀旧实例(包括迁移发起进程)并清理旧目录。
    let child = match Command::new(&args.setup).arg("/S").spawn() {
        Ok(c) => c,
        Err(e) => {
            crate::diag::error(
                "selfmigrate",
                format!("启动安装包失败 setup={} error={e}", args.setup.display()),
            );
            return fallback_relaunch(args, 2);
        }
    };
    crate::native::wait_process_exit(child.id(), SETUP_WAIT_MS);

    // 2) 找新装的正式版(Setup 成功才会写这个键)
    let loc = crate::native::read_hkcu_string(REG_UNINST_NEW, "InstallLocation");
    if !loc.trim().is_empty() {
        let new_exe = Path::new(loc.trim()).join(NEW_EXE_NAME);
        if new_exe.is_file() {
            let mut cmd = Command::new(&new_exe);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const DETACHED_PROCESS: u32 = 0x0000_0008;
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
            }
            match cmd.spawn() {
                Ok(_) => return 0,
                Err(e) => crate::diag::error(
                    "selfmigrate",
                    format!("启动新版本失败 exe={} error={e}", new_exe.display()),
                ),
            }
        }
    }

    // 3) 安装失败/键没写出来:回拉旧目录 exe 保底,让用户至少还有应用可用
    fallback_relaunch(args, 5)
}

fn fallback_relaunch(args: &MigrateArgs, code_if_fail: i32) -> i32 {
    let mut cmd = Command::new(&args.old_exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    match cmd.spawn() {
        Ok(_) => code_if_fail,
        Err(e) => {
            crate::diag::error(
                "selfmigrate",
                format!("回拉旧版本失败 exe={} error={e}", args.old_exe.display()),
            );
            code_if_fail + 1
        }
    }
}

// ---------- 清单与下载 ----------

#[derive(Debug, Clone, serde::Deserialize)]
struct InstallerMeta {
    #[serde(default)]
    version: String,
    #[serde(default)]
    sha256: String,
    #[serde(default, rename = "minisignSignature")]
    minisign_signature: String,
    // downloadUrl 也可以从清单里拿,但端点固定(/api/public/app/download),
    // 直接硬编码,避免多一层相对路径拼接分支
    #[serde(default, rename = "downloadUrl")]
    #[allow(dead_code)]
    download_url: String,
}

#[derive(serde::Deserialize)]
struct LatestFull {
    #[serde(default)]
    installer: Option<InstallerMeta>,
}

fn http() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .connect_timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| {
            crate::diag::error("selfmigrate", format!("创建 HTTP 客户端失败 error={e}"));
            format!("创建 HTTP 客户端失败: {e}")
        })
}

/// 当前时间(Unix 秒;config.self_migrate_at 标记用)
pub fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// 拉清单并核对安装包版本。返回 Some((sha256, minisign_signature)) 表示
/// Setup 版本与期望一致;None = 清单没有安装包或版本不一致,
/// **绝不下载错版本的 Setup**。
pub fn check_installer_matches(
    base_url: &str,
    expected_version: &str,
) -> Result<Option<(String, String)>, String> {
    let base = base_url.trim_end_matches('/');
    let url = format!("{base}/api/public/app/latest");
    let resp = http()?
        .get(&url)
        .header("Origin", base)
        .send()
        .map_err(|e| {
            crate::diag::net_failure("selfmigrate", "拉取更新清单", &url, &e);
            format!("拉取更新清单失败: {e}")
        })?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        crate::diag::http_failure("selfmigrate", "更新清单", &url, status, &body);
        return Err(format!("更新清单 HTTP {status}"));
    }
    let text = resp.text().map_err(|e| {
        crate::diag::net_failure("selfmigrate", "读取更新清单", &url, &e);
        format!("解析清单失败: {e}")
    })?;
    let body: LatestFull = serde_json::from_str(&text).map_err(|e| {
        crate::diag::parse_failure("selfmigrate", "更新清单", &url, &e, &text);
        format!("解析清单失败: {e}")
    })?;
    let Some(inst) = body.installer else {
        crate::diag::info(
            "selfmigrate",
            format!(
                "清单没有安装包 expected={expected_version} url={}",
                crate::diag::redact_url(&url)
            ),
        );
        return Ok(None);
    };
    if inst.version != expected_version {
        crate::diag::info(
            "selfmigrate",
            format!(
                "清单安装包版本不匹配 expected={expected_version} actual={}",
                inst.version
            ),
        );
        return Ok(None);
    }
    Ok(Some((inst.sha256, inst.minisign_signature)))
}

/// 下载 Setup 到 dst;先校验 sha256 再校验 minisign 签名。
fn download_installer(
    base_url: &str,
    download_url: &str,
    sha256: &str,
    minisign_signature: &str,
    dst: &Path,
) -> Result<(), String> {
    let url = if download_url.starts_with("http") {
        download_url.to_string()
    } else if download_url.starts_with('/') {
        format!("{}{}", base_url.trim_end_matches('/'), download_url)
    } else {
        format!("{}/api/public/app/download", base_url.trim_end_matches('/'))
    };
    let base = base_url.trim_end_matches('/');
    let resp = http()?
        .get(&url)
        .header("Origin", base)
        .send()
        .map_err(|e| {
            crate::diag::net_failure("selfmigrate", "下载安装包", &url, &e);
            format!("下载安装包失败: {e}")
        })?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let body = resp.text().unwrap_or_default();
        crate::diag::http_failure("selfmigrate", "下载安装包", &url, status, &body);
        return Err(format!("下载安装包 HTTP {status}"));
    }
    let bytes = resp.bytes().map_err(|e| {
        crate::diag::net_failure("selfmigrate", "读取安装包", &url, &e);
        format!("读取安装包失败: {e}")
    })?;
    if !sha256.trim().is_empty() {
        let got = crate::util::sha256_hex(&bytes);
        if !got.eq_ignore_ascii_case(sha256.trim()) {
            crate::diag::error(
                "selfmigrate",
                format!(
                    "安装包摘要不符 path={} bytes={} expected={} actual={}",
                    dst.display(),
                    bytes.len(),
                    sha256.trim().chars().take(16).collect::<String>(),
                    got.chars().take(16).collect::<String>()
                ),
            );
            return Err("安装包摘要不符,已放弃迁移".to_string());
        }
    }
    crate::selfupdate::verify_signature(&bytes, minisign_signature).map_err(|e| {
        crate::diag::error(
            "selfmigrate",
            format!("安装包签名校验失败 path={} error={e}", dst.display()),
        );
        format!("安装包签名校验失败：{e}")
    })?;
    std::fs::write(dst, &bytes).map_err(|e| {
        crate::diag::error(
            "selfmigrate",
            format!(
                "写入安装包失败 path={} bytes={} error={e}",
                dst.display(),
                bytes.len()
            ),
        );
        format!("写入安装包失败: {e}")
    })
}

/// 编排入口:核对版本 → 下载 → spawn 迁移辅助进程。
/// `expected_version` = 要安装的 Setup 版本(迁移路径传 APP_VERSION;
/// reinstall 更新模式传目标新版本)。Ok(()) = 已交棒(本进程即将被 Setup
/// 杀掉);Err = 未发起,调用方回退。
pub fn orchestrate(base_url: &str, expected_version: &str) -> Result<(), String> {
    let base = base_url.trim_end_matches('/');
    let Some((sha, minisig)) = check_installer_matches(base, expected_version)? else {
        return Err("清单里没有与期望版本一致的安装包".to_string());
    };

    let dst = std::env::temp_dir().join(format!("trovepal-migrate-{}.exe", std::process::id()));
    download_installer(base, "/api/public/app/download", &sha, &minisig, &dst)?;

    let helper = crate::update_helper::stage_self_copy().map_err(|e| {
        crate::diag::error(
            "selfmigrate",
            format!(
                "准备迁移辅助进程失败 setup={} pid={} error={e}",
                dst.display(),
                std::process::id()
            ),
        );
        e
    })?;
    let old_exe = std::env::current_exe().map_err(|e| {
        crate::diag::error(
            "selfmigrate",
            format!(
                "取当前程序路径失败 setup={} pid={} error={e}",
                dst.display(),
                std::process::id()
            ),
        );
        format!("取当前程序路径失败: {e}")
    })?;
    Command::new(&helper)
        .arg(MIGRATE_FLAG)
        .arg("--setup")
        .arg(&dst)
        .arg("--old-exe")
        .arg(&old_exe)
        .spawn()
        .map_err(|e| {
            crate::diag::error(
                "selfmigrate",
                format!(
                    "启动迁移辅助进程失败 helper={} setup={} old_exe={} pid={} error={e}",
                    helper.display(),
                    dst.display(),
                    old_exe.display(),
                    std::process::id()
                ),
            );
            format!("启动迁移辅助进程失败: {e}")
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrate_args_parse() {
        let argv = vec![
            "app.exe".to_string(),
            MIGRATE_FLAG.to_string(),
            "--setup".to_string(),
            r"C:\Temp\s.exe".to_string(),
            "--old-exe".to_string(),
            r"C:\Old\TrovePalTools.exe".to_string(),
        ];
        let a = migrate_args_from(&argv).expect("should parse");
        assert_eq!(a.setup, PathBuf::from(r"C:\Temp\s.exe"));
        assert_eq!(a.old_exe, PathBuf::from(r"C:\Old\TrovePalTools.exe"));

        // 缺参数 → None(宁可当普通启动)
        let bad = vec!["app.exe".to_string(), MIGRATE_FLAG.to_string()];
        assert!(migrate_args_from(&bad).is_none());
        // 无标志 → None
        assert!(migrate_args_from(&["app.exe".to_string()]).is_none());
    }

    /// 清单形状:installer 子对象解析;check_installer_matches 的版本守卫
    /// 只放行期望版本(绝不装错版本)。
    #[test]
    fn installer_meta_version_guard_semantics() {
        let body = r#"{
            "version": "1.0.3",
            "installer": { "version": "1.0.3", "fileName": "TrovePalTools-Setup-1.0.3.exe",
                           "sizeBytes": 1, "sha256": "ab", "downloadUrl": "/api/public/app/download",
                           "minisignSignature": "minisig-b64" }
        }"#;
        let full: LatestFull = serde_json::from_str(body).expect("应可解析");
        let inst = full.installer.expect("installer 段应存在");
        assert_eq!(inst.version, "1.0.3");
        assert_eq!(inst.sha256, "ab");
        assert_eq!(inst.minisign_signature, "minisig-b64");
        // 版本守卫语义(见 check_installer_matches):installer.version 必须
        // 等于期望版本才放行 —— 绝不下载错版本的 Setup
        assert!(inst.version == "1.0.3");
        assert!(inst.version != "1.0.4");
        // installer 缺失(旧后端形状)→ None,不迁移
        let none_body = r#"{"version":"1.0.3"}"#;
        let full2: LatestFull = serde_json::from_str(none_body).expect("应可解析");
        assert!(full2.installer.is_none());
    }

    #[test]
    fn unix_now_sane() {
        let now = unix_now();
        assert!(now > 1_700_000_000, "unix 秒时间戳应合理: {now}");
    }
}
