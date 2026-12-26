//! 自更新辅助进程:父进程退出后原子替换 exe 并重启新版本。
//!
//! 为什么需要独立进程:Windows 上运行中的 exe 文件被系统锁定,不能覆盖或改名。
//! 所以主进程把「换文件 + 重启」这件事交给一个**自身的临时副本**去做:
//!
//! ```text
//!   主进程(安装目录\trovepal-tools.exe, 运行中)
//!     ├─ 新版本已验签落盘 → 复制到安装目录\trovepal-tools.exe.new (同盘,保证 rename 原子)
//!     ├─ 复制自身 → %TEMP%\trovepal-update-<pid>.exe
//!     ├─ spawn 临时副本 --update-helper --parent-pid <pid> --staged <new> --target <exe>
//!     └─ 立即退出(释放文件锁)
//!             ↓
//!   辅助进程(%TEMP% 副本,不锁安装目录)
//!     ├─ WaitForSingleObject(父进程句柄) 等父进程真正退出
//!     ├─ rename(target → target.old)  ← 重试,等 Explorer/杀软释放句柄
//!     ├─ rename(staged → target)
//!     ├─ spawn target <原启动参数>
//!     ├─ 清理 target.old(失败留给下次启动清理)
//!     └─ 退出
//! ```
//!
//! 关键点:辅助进程必须是 %TEMP% 的副本。如果直接从安装目录的 exe 带参数启动自身,
//! 新进程会再次锁住同一个文件,rename 永远失败 —— 这是自更新最常见的坑。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// 命令行标志:出现即进入辅助进程模式,绝不初始化 GUI
pub const HELPER_FLAG: &str = "--update-helper";

const TMP_PREFIX: &str = "trovepal-update-";
const PARENT_WAIT_MS: u32 = 30_000;
const RENAME_TIMEOUT: Duration = Duration::from_secs(20);
const RENAME_INTERVAL: Duration = Duration::from_millis(300);

#[derive(Debug, Clone)]
pub struct HelperArgs {
    /// 需要等待退出的父进程(启动本辅助进程的那个实例)
    pub parent_pid: u32,
    /// 已验签的新 exe(与 target 同盘,rename 才是原子的)
    pub staged: PathBuf,
    /// 目标位置(当前正在运行的 exe 路径)
    pub target: PathBuf,
    /// 重启时透传的参数(原样还原用户的启动方式,如 `--tray`)
    pub relaunch: Vec<String>,
}

fn arg_value(args: &[String], key: &str) -> Option<String> {
    let mut it = args.iter();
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

/// 解析命令行:非辅助进程返回 None(调用方继续走 GUI)。
/// 参数缺失时也返回 None —— 宁可正常启动,也不要卡在一个残缺的更新流程里。
pub fn parse_args() -> Option<HelperArgs> {
    let argv: Vec<String> = std::env::args().collect();
    if !argv.iter().any(|a| a == HELPER_FLAG) {
        return None;
    }
    let parent_pid: u32 = arg_value(&argv, "--parent-pid")?.parse().ok()?;
    let staged = PathBuf::from(arg_value(&argv, "--staged")?);
    let target = PathBuf::from(arg_value(&argv, "--target")?);

    // 重启参数以 base64(JSON 数组)透传,避免空格/引号转义问题
    let mut relaunch = Vec::new();
    if let Some(b64) = arg_value(&argv, "--relaunch") {
        if let Some(bytes) = crate::util::b64_decode(&b64) {
            if let Ok(v) = serde_json::from_slice::<Vec<String>>(&bytes) {
                relaunch = v;
            }
        }
    }

    Some(HelperArgs {
        parent_pid,
        staged,
        target,
        relaunch,
    })
}

/// 目标同目录下的 `<name>.old`(旧版本暂存位)
fn old_path(target: &Path) -> PathBuf {
    let mut s = target.as_os_str().to_os_string();
    s.push(".old");
    PathBuf::from(s)
}

/// 入口:执行替换并退出进程。返回值只用于测试,生产路径直接 exit。
pub fn run(args: &HelperArgs) -> ! {
    let code = execute(args);
    std::process::exit(code);
}

fn execute(args: &HelperArgs) -> i32 {
    // 1) 等父进程退出。父进程退出后它对 target 的文件锁才释放;
    //    句柄等不到(父进程已死/权限不足)也继续,后面 rename 会重试兜底。
    if !crate::native::wait_process_exit(args.parent_pid, PARENT_WAIT_MS) {
        crate::diag::error(
            "update-helper",
            format!(
                "等待父进程退出超时 pid={} timeout_ms={} target={}",
                args.parent_pid,
                PARENT_WAIT_MS,
                args.target.display()
            ),
        );
    } else {
        crate::diag::debug(
            "update-helper",
            format!(
                "父进程已退出 pid={} target={}",
                args.parent_pid,
                args.target.display()
            ),
        );
    }

    let old = old_path(&args.target);

    // 2) 清理上次更新遗留的 .old(可能当时被占用没删掉)
    let _ = std::fs::remove_file(&old);

    // 3) 把运行中的 exe 挪开。杀软/Explorer 常常在父进程退出后还短暂持有句柄,
    //    所以这里必须重试而不是 rename 一次就放弃。
    let deadline = Instant::now() + RENAME_TIMEOUT;
    let mut moved = false;
    let mut last_rename_error = None;
    while Instant::now() < deadline {
        match std::fs::rename(&args.target, &old) {
            Ok(()) => {
                moved = true;
                break;
            }
            Err(e) => {
                last_rename_error = Some(e);
                std::thread::sleep(RENAME_INTERVAL);
            }
        }
    }

    if !moved {
        crate::diag::warn(
            "update-helper",
            format!(
                "移动旧版失败，尝试复制 staged={} target={} old={} pid={} error={:?}",
                args.staged.display(),
                args.target.display(),
                old.display(),
                args.parent_pid,
                last_rename_error
            ),
        );
        // 目标已不在原位(便携版被手动移动/删除):直接把新版写到目标路径即可
        return match std::fs::copy(&args.staged, &args.target) {
            Ok(_) => {
                let _ = std::fs::remove_file(&args.staged);
                relaunch(args)
            }
            Err(e) => {
                crate::diag::error(
                    "update-helper",
                    format!(
                        "复制新版失败 staged={} target={} pid={} error={e}",
                        args.staged.display(),
                        args.target.display(),
                        args.parent_pid
                    ),
                );
                2
            }
        };
    }

    // 4) 新版就位。staged 与 target 同盘 → rename 原子替换;
    //    万一不同盘(用户把数据目录改到别的盘),退化为 copy。
    if let Err(rename_err) = std::fs::rename(&args.staged, &args.target) {
        crate::diag::warn(
            "update-helper",
            format!(
                "重命名新版失败，尝试复制 staged={} target={} error={rename_err}",
                args.staged.display(),
                args.target.display()
            ),
        );
        if let Err(copy_err) = std::fs::copy(&args.staged, &args.target) {
            crate::diag::error("update-helper", format!("替换 exe 失败 staged={} target={} old={} pid={} rename_error={rename_err} copy_error={copy_err}", args.staged.display(), args.target.display(), old.display(), args.parent_pid));
            // 彻底失败:还原旧版本,让用户至少还能用
            if let Err(e) = std::fs::rename(&old, &args.target) {
                crate::diag::error(
                    "update-helper",
                    format!(
                        "还原旧版失败 old={} target={} error={e}",
                        old.display(),
                        args.target.display()
                    ),
                );
            }
            return 3;
        }
        let _ = std::fs::remove_file(&args.staged);
    }

    // 5) 清掉旧版本(此刻可能仍被占用,留给下次启动清理)
    let _ = std::fs::remove_file(&old);

    // 6) 重启。DETACHED_PROCESS 让新进程不依附本辅助进程的 console/作业对象,
    //    辅助进程退出后它继续独立运行。
    relaunch(args)
}

fn relaunch(args: &HelperArgs) -> i32 {
    let mut cmd = Command::new(&args.target);
    cmd.args(&args.relaunch);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    match cmd.spawn() {
        Ok(_) => 0,
        Err(e) => {
            crate::diag::error(
                "update-helper",
                format!(
                    "重启新版失败 target={} pid={} error={e}",
                    args.target.display(),
                    args.parent_pid
                ),
            );
            4
        }
    }
}

/// 把当前 exe 复制到 %TEMP%,返回临时副本路径。
/// 主进程在 spawn 辅助进程前调用 —— 绝不能让辅助进程直接跑安装目录里的 exe。
pub fn stage_self_copy() -> Result<PathBuf, String> {
    let cur = std::env::current_exe().map_err(|e| {
        crate::diag::error(
            "update-helper",
            format!("获取当前 exe 路径失败 pid={} error={e}", std::process::id()),
        );
        e.to_string()
    })?;
    let tmp = std::env::temp_dir().join(format!("{TMP_PREFIX}{}.exe", std::process::id()));
    std::fs::copy(&cur, &tmp).map_err(|e| {
        crate::diag::error(
            "update-helper",
            format!(
                "复制更新辅助进程失败 source={} target={} pid={} error={e}",
                cur.display(),
                tmp.display(),
                std::process::id()
            ),
        );
        format!("复制更新辅助进程失败: {e}")
    })?;
    Ok(tmp)
}

/// 清理 %TEMP% 里历史遗留的辅助进程副本(启动时调用一次)。
/// 正在运行的副本删不掉,`remove_file` 失败直接忽略。
pub fn cleanup_stale_copies() {
    let dir = std::env::temp_dir();
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(s) = name.to_str() else { continue };
        if s.starts_with(TMP_PREFIX) && s.ends_with(".exe") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tphelper-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// 核心替换路径:旧 exe 挪成 .old、新 exe 就位、staged 消失。
    /// parent_pid=0 让 wait_process_exit 立刻返回;target 不是有效 PE,
    /// 所以 relaunch 必然失败 —— 这正好让我们在不启动真进程的前提下验证文件操作。
    #[test]
    fn replaces_target_and_consumes_staged() {
        let dir = tmp_dir("swap");
        let target = dir.join("app.exe");
        let staged = dir.join("app.exe.new");
        std::fs::write(&target, b"OLD-BUILD").unwrap();
        std::fs::write(&staged, b"NEW-BUILD").unwrap();

        let args = HelperArgs {
            parent_pid: 0,
            staged: staged.clone(),
            target: target.clone(),
            relaunch: vec![],
        };
        let code = execute(&args);

        assert_eq!(code, 4, "target 不是可执行文件,relaunch 应失败");
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"NEW-BUILD",
            "新版本应已就位"
        );
        assert!(!staged.exists(), "staged 应被消费掉");
        assert!(!old_path(&target).exists(), "旧版本应被清理");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 目标已不在原位(便携版被移走)时,退化为直接写目标路径。
    #[test]
    fn writes_target_when_original_missing() {
        let dir = tmp_dir("missing");
        let target = dir.join("gone.exe");
        let staged = dir.join("gone.exe.new");
        std::fs::write(&staged, b"NEW-BUILD").unwrap();

        let args = HelperArgs {
            parent_pid: 0,
            staged: staged.clone(),
            target: target.clone(),
            relaunch: vec![],
        };
        let code = execute(&args);

        assert_eq!(code, 4, "仍会尝试重启,restart 失败返回 4");
        assert_eq!(std::fs::read(&target).unwrap(), b"NEW-BUILD");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_path_appends_suffix() {
        assert_eq!(
            old_path(Path::new(r"C:\x\trovepal-tools.exe")),
            PathBuf::from(r"C:\x\trovepal-tools.exe.old")
        );
    }
}
