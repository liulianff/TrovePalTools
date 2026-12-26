//! 启动游戏：**始终打开 Glyph 启动器**（与当前安装目标无关）。
//! 不自动点 Play、不直接启动 Trove_x64.exe、不走 Steam 协议。
//!
//! 当前目标是 Steam 时，`game_dir` 会是 Steam 的 Trove Live 目录，
//! 向上找不到 Glyph 根目录，此时回退到注册表探测到的 Glyph 安装目录。

use std::path::{Path, PathBuf};

use crate::{diag, gamedir, native};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    /// 已拉起 GlyphClientApp.exe（路径）
    GlyphStarted(String),
    /// Glyph 已经在运行，未重复启动
    GlyphAlreadyRunning,
    /// Trove 本体已在运行
    GameAlreadyRunning,
}

/// 从游戏 Live 目录向上（Live → Trove → Games → Glyph 根）找启动器。
pub fn glyph_launcher(game_dir: &str) -> Option<PathBuf> {
    let root = Path::new(game_dir).ancestors().nth(3)?;
    for name in ["GlyphClientApp.exe", "GlyphClient.exe"] {
        let candidate = root.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 选择要启动的 Glyph 启动器：
/// - 优先当前目标目录旁的 Glyph（Steam 的 `common\Trove\GlyphClientApp.exe` 就是 Steam 版启动器；
///   Glyph 的 `D:\Game\Glyph\GlyphClientApp.exe` 同理）；
/// - 其次读卸载项 `Glyph` 的启动器根（对齐 Avalonia 版 GetTrovePath）；
/// - 最后从 `Glyph Trove` 的 Live 目录向上三级推导。
fn choose_launcher(game_dir: &str) -> Option<PathBuf> {
    glyph_launcher(game_dir)
        .or_else(gamedir::detect_glyph_launcher)
        .or_else(|| gamedir::detect_glyph().as_deref().and_then(glyph_launcher))
}

/// 给设置页展示/复用：解析当前目标实际会启动的 Glyph 启动器。
pub fn resolve_launcher(game_dir: &str) -> Option<PathBuf> {
    choose_launcher(game_dir)
}

fn activate_glyph_window() {
    for title in ["Glyph", "Glyph Client", "GlyphClient"] {
        let hwnd = native::find_window_by_title(title);
        if hwnd != 0 && native::activate_window(hwnd) {
            return;
        }
    }
}

/// 以管理员身份打开 Glyph 启动器。`game_dir` 用于定位当前安装自带的 Glyph
/// （Steam 版就是 `common\Trove\GlyphClientApp.exe`），找不到才回退注册表 Glyph。
pub fn launch(game_dir: &str) -> Result<LaunchOutcome, String> {
    if gamedir::is_game_running() {
        diag::info("launch", "游戏已在运行，跳过启动");
        return Ok(LaunchOutcome::GameAlreadyRunning);
    }

    if native::is_running(&["GlyphClientApp.exe", "GlyphClient.exe"]) {
        activate_glyph_window();
        diag::info("launch", "Glyph 已在运行，激活窗口");
        return Ok(LaunchOutcome::GlyphAlreadyRunning);
    }

    let launcher = choose_launcher(game_dir).ok_or_else(|| {
        diag::error(
            "launch",
            format!(
                "未找到 Glyph 启动器 game_dir={game_dir}（Steam/Glyph 安装目录都没有 GlyphClientApp.exe）"
            ),
        );
        "未找到 Glyph 启动器（Steam/Glyph 安装目录里都没有 GlyphClientApp.exe）".to_string()
    })?;
    let parent = launcher
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    diag::info(
        "launch",
        format!(
            "以管理员启动 Glyph launcher={} cwd={}",
            launcher.display(),
            parent.display()
        ),
    );
    // Glyph 更新/写游戏目录需要管理员；始终以提权方式启动（会弹 UAC）
    native::runas_launch(&launcher, Some(&parent)).map_err(|e| match e {
        native::RunAsError::Cancelled => {
            diag::info("launch", "用户取消了 UAC 授权");
            "已取消管理员授权".to_string()
        }
        native::RunAsError::Failed(msg) => {
            diag::error(
                "launch",
                format!(
                    "以管理员启动 Glyph 失败 launcher={} err={msg}",
                    launcher.display()
                ),
            );
            format!("以管理员启动 Glyph 失败: {msg}")
        }
    })?;
    Ok(LaunchOutcome::GlyphStarted(
        launcher.to_string_lossy().to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 本机真实 Glyph 目录（默认忽略）。
    #[test]
    #[ignore = "依赖本机 Glyph 安装路径"]
    fn live_glyph_launcher_exists() {
        let p = glyph_launcher(r"D:\Game\Glyph\Games\Trove\Live").expect("launcher");
        println!("launcher: {}", p.display());
        assert!(p.ends_with("GlyphClientApp.exe"));
    }

    /// 注册表 `Glyph` 卸载项直接给启动器根（默认忽略）。
    #[test]
    #[ignore = "依赖本机 Glyph 安装"]
    fn live_registry_glyph_launcher() {
        let p = gamedir::detect_glyph_launcher().expect("registry Glyph launcher");
        println!("registry launcher: {}", p.display());
        assert!(p.ends_with("GlyphClientApp.exe"));
    }

    /// Steam 目标：使用 Steam `common\Trove` 目录里自带的那套 Glyph。
    #[test]
    #[ignore = "依赖本机 Steam 安装"]
    fn steam_target_uses_bundled_glyph() {
        let steam = r"D:\Game\Steam\steamapps\common\Trove\Games\Trove\Live";
        let p = choose_launcher(steam).expect("launcher");
        println!("chosen launcher: {}", p.display());
        assert!(p.ends_with("GlyphClientApp.exe"));
        assert!(
            p.to_string_lossy().contains("steamapps"),
            "Steam 目标应使用 Steam 目录里自带的 Glyph"
        );
    }
}
