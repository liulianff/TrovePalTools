//! 游戏目录探测与进程检测(与 1.0.2 的 template.iss MyDestDir 同源):
//!
//! - 平台内解析顺序:配置覆盖 > 该平台注册表 > 运行中游戏进程路径兜底
//! - Steam 注册表:`Steam App 304050` InstallLocation + `\Games\Trove\Live`
//! - Glyph Live 注册表:`Glyph Trove` InstallLocation(直用)
//! - Glyph 启动器注册表:`Glyph` InstallLocation(含 GlyphClientApp.exe)
//! - Glyph PTS 是独立安装项(`Glyph Trove PTS-US`)
//! - 卸载项统一按 HKLM/HKCU × 64/32 四组探测(对齐 Avalonia 版 GetTrovePath)

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::eq_fold;
use crate::i18n;
use crate::native;

const STEAM_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Steam App 304050";
const GLYPH_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Glyph Trove";
const GLYPH_LAUNCHER_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Glyph";
const GLYPH_PTS_SUBKEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\Glyph Trove PTS-US";

pub const PLATFORM_STEAM: &str = "steam";
pub const PLATFORM_GLYPH: &str = "glyph";
pub const PLATFORM_CUSTOM: &str = "custom";

/// 游戏主进程名候选(代码内写死,不再由配置提供)
pub const GAME_PROCESS_NAMES: [&str; 2] = ["Trove_x64.exe", "Trove.exe"];

/// 目录来源稳定码(显示名由前端 `t(via.*)` 映射)
pub const VIA_STEAM_REGISTRY: &str = "steam-registry";
pub const VIA_GLYPH_REGISTRY: &str = "glyph-registry";
pub const VIA_CUSTOM: &str = "custom";
pub const VIA_PROCESS: &str = "process";

/// 单平台探测结果
#[derive(Debug, Clone, Serialize)]
#[allow(dead_code)]
pub struct Detected {
    pub id: String,
    pub dir: String,
    pub via: String,
}

/// 模组管理的一个目标目录
#[derive(Debug, Clone, Serialize)]
pub struct ModTarget {
    /// SteamLive | SteamPTS | GlyphLive | GlyphPTS | CustomLive | CustomPTS
    pub id: String,
    /// steam | glyph | custom
    pub platform: String,
    /// Live | PTS
    pub variant: String,
    /// 游戏 Live/PTS 目录;空 = 未检测到
    pub dir: String,
}

/// 是否游戏目录:存在 `Trove_x64.exe` 或 32 位 `Trove.exe`。
/// Avalonia 版 GetTrovePath 用 Trove.exe 校验；这里两者都接受，兼容旧安装。
pub fn validate_game_dir(dir: &str) -> bool {
    if dir.is_empty() {
        return false;
    }
    let dir = Path::new(dir);
    dir.join("Trove_x64.exe").is_file() || dir.join("Trove.exe").is_file()
}

/// 读注册表 InstallLocation;`append_steam_suffix` 时拼 `Games\Trove\Live`
fn from_registry(subkey: &str, append_steam_suffix: bool) -> Option<String> {
    let loc = native::read_uninstall_value(subkey, "InstallLocation")?;
    let loc = loc.trim();
    if loc.is_empty() {
        return None;
    }
    let loc = native::expand_env(loc);
    let mut dir = PathBuf::from(loc.trim_end_matches(['\\', '/']).to_string());
    if append_steam_suffix {
        dir = dir.join("Games").join("Trove").join("Live");
    }
    if dir.is_dir() {
        Some(dir.to_string_lossy().to_string())
    } else {
        None
    }
}

/// Steam 版安装根(InstallLocation,不拼 Games\Trove\Live)
fn steam_root() -> Option<String> {
    from_registry(STEAM_SUBKEY, false)
}

/// 探测 Steam 版游戏目录
pub fn detect_steam() -> Option<String> {
    from_registry(STEAM_SUBKEY, true)
}

/// 探测 Glyph 版游戏目录
pub fn detect_glyph() -> Option<String> {
    from_registry(GLYPH_SUBKEY, false)
}

/// 探测 Glyph 启动器（卸载项 `Glyph` 的 InstallLocation，校验 GlyphClientApp.exe）。
/// 对齐 Avalonia 版 GetTrovePath：`Glyph` 是启动器根，`Glyph Trove` 才是 Live。
pub fn detect_glyph_launcher() -> Option<PathBuf> {
    let loc = native::read_uninstall_value(GLYPH_LAUNCHER_SUBKEY, "InstallLocation")?;
    let loc = native::expand_env(loc.trim());
    let loc = loc.trim_end_matches(['\\', '/']);
    if loc.is_empty() {
        return None;
    }
    let root = PathBuf::from(loc);
    for name in ["GlyphClientApp.exe", "GlyphClient.exe"] {
        let exe = root.join(name);
        if exe.is_file() {
            return Some(exe);
        }
    }
    None
}

/// 枚举两平台探测结果(各自独立,互不短路)
#[allow(dead_code)]
pub fn detect_all() -> Vec<Detected> {
    let mut out = Vec::with_capacity(2);
    match detect_steam() {
        Some(dir) => out.push(Detected {
            id: PLATFORM_STEAM.to_string(),
            dir,
            via: VIA_STEAM_REGISTRY.to_string(),
        }),
        None => out.push(Detected {
            id: PLATFORM_STEAM.to_string(),
            dir: String::new(),
            via: String::new(),
        }),
    }
    match detect_glyph() {
        Some(dir) => out.push(Detected {
            id: PLATFORM_GLYPH.to_string(),
            dir,
            via: VIA_GLYPH_REGISTRY.to_string(),
        }),
        None => out.push(Detected {
            id: PLATFORM_GLYPH.to_string(),
            dir: String::new(),
            via: String::new(),
        }),
    }
    out
}

/// 返回 (steam, glyph) 两平台探测目录,未检测到为空串
pub fn detect_all_dirs() -> (String, String) {
    (
        detect_steam().unwrap_or_default(),
        detect_glyph().unwrap_or_default(),
    )
}

/// 枚举注册表可探测的 4 个模组目标(自定义目标由上层按配置追加)
pub fn detect_mod_targets() -> Vec<ModTarget> {
    let mut out = Vec::with_capacity(4);
    if let Some(root) = steam_root() {
        for v in ["Live", "PTS"] {
            let dir = Path::new(&root).join("Games").join("Trove").join(v);
            let dir_s = dir.to_string_lossy().to_string();
            if validate_game_dir(&dir_s) {
                out.push(ModTarget {
                    id: format!("Steam{v}"),
                    platform: PLATFORM_STEAM.to_string(),
                    variant: v.to_string(),
                    dir: dir_s,
                });
            }
        }
    }
    if let Some(dir) = from_registry(GLYPH_SUBKEY, false) {
        if validate_game_dir(&dir) {
            out.push(ModTarget {
                id: "GlyphLive".to_string(),
                platform: PLATFORM_GLYPH.to_string(),
                variant: "Live".to_string(),
                dir,
            });
        }
    }
    if let Some(dir) = from_registry(GLYPH_PTS_SUBKEY, false) {
        if validate_game_dir(&dir) {
            out.push(ModTarget {
                id: "GlyphPTS".to_string(),
                platform: PLATFORM_GLYPH.to_string(),
                variant: "PTS".to_string(),
                dir,
            });
        }
    }
    out
}

/// 解析自定义安装根:根目录本身含游戏 exe 直接用,否则按 Steam 布局拼
/// `Games\Trove\<variant>` 再验
pub fn custom_game_dir(root: &str, variant: &str) -> String {
    let root = root.trim();
    if root.is_empty() {
        return String::new();
    }
    if validate_game_dir(root) {
        return root.to_string();
    }
    let alt = Path::new(root).join("Games").join("Trove").join(variant);
    let alt_s = alt.to_string_lossy().to_string();
    if validate_game_dir(&alt_s) {
        alt_s
    } else {
        String::new()
    }
}

/// 从用户选择的目录解析游戏目录：先认目录自身与标准布局
/// (`Games\Trove\<Live|PTS>`)，否则在目录下做有界向下搜索。
///
/// 覆盖「把 Glyph 安装根 / 启动器根 / 任意上层目录直接交给程序」的场景，
/// 返回 `(游戏目录, "Live" | "PTS")`。
pub fn resolve_game_dir_under(root: &str) -> Option<(String, String)> {
    let root = root.trim().trim_matches('"').trim();
    if root.is_empty() {
        return None;
    }
    let root_path = Path::new(root);
    if !root_path.is_dir() {
        return None;
    }
    let prefer_pts = root.to_lowercase().contains("pts");

    let mut live = None;
    let mut pts = None;
    for (variant, slot) in [("Live", &mut live), ("PTS", &mut pts)] {
        let dir = custom_game_dir(root, variant);
        if !dir.is_empty() {
            *slot = Some(dir);
        }
    }
    if live.is_none() && pts.is_none() {
        scan_game_dirs(root_path, &mut live, &mut pts);
    }
    pick_variant(live, pts, prefer_pts)
}

/// 两个变体都找到时按路径里的 pts 提示取舍，默认 Live。
fn pick_variant(
    live: Option<String>,
    pts: Option<String>,
    prefer_pts: bool,
) -> Option<(String, String)> {
    match (live, pts) {
        (Some(l), Some(p)) => Some(if prefer_pts {
            (p, "PTS".to_string())
        } else {
            (l, "Live".to_string())
        }),
        (Some(l), None) => Some((l, "Live".to_string())),
        (None, Some(p)) => Some((p, "PTS".to_string())),
        (None, None) => None,
    }
}

/// 有界向下搜索含游戏 exe 的目录（深度 ≤ 4、目录数 ≤ 1500）。
/// 找到游戏目录后不再深入其内部；跳过系统/缓存类目录避免扫盘。
fn scan_game_dirs(root: &Path, live: &mut Option<String>, pts: &mut Option<String>) {
    use std::collections::VecDeque;

    const MAX_DEPTH: usize = 4;
    const MAX_VISITED: usize = 1500;
    const SKIP: [&str; 10] = [
        "$recycle.bin",
        "system volume information",
        "windows",
        "program files",
        "program files (x86)",
        "programdata",
        "languages",
        "mods",
        "node_modules",
        ".git",
    ];

    let mut queue = VecDeque::from([(root.to_path_buf(), 0usize)]);
    let mut visited = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_VISITED {
            break;
        }
        let dir_s = dir.to_string_lossy().to_string();
        if validate_game_dir(&dir_s) {
            if dir_s.to_lowercase().contains("pts") {
                if pts.is_none() {
                    *pts = Some(dir_s);
                }
            } else if live.is_none() {
                *live = Some(dir_s);
            }
            if live.is_some() && pts.is_some() {
                break;
            }
            continue; // 游戏目录内部不再往下扫
        }
        if depth >= MAX_DEPTH {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if name.starts_with('.') || SKIP.contains(&name.as_str()) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() || ft.is_symlink() {
                continue;
            }
            queue.push_back((entry.path(), depth + 1));
        }
    }
}

fn via_of(id: &str) -> &'static str {
    match id {
        "SteamLive" | "SteamPTS" => VIA_STEAM_REGISTRY,
        "GlyphLive" | "GlyphPTS" => VIA_GLYPH_REGISTRY,
        _ => VIA_CUSTOM,
    }
}

/// 按目标 id 解析游戏目录。自定义根走双规则校验;全部未命中时以运行中游戏进程兜底。
pub fn resolve_target_dir(
    id: &str,
    custom_live: &str,
    custom_pts: &str,
) -> Result<(String, String), String> {
    let detected = match id {
        "SteamLive" | "SteamPTS" => {
            let variant = if id == "SteamPTS" { "PTS" } else { "Live" };
            steam_root()
                .map(|root| {
                    Path::new(&root)
                        .join("Games")
                        .join("Trove")
                        .join(variant)
                        .to_string_lossy()
                        .to_string()
                })
                .unwrap_or_default()
        }
        "GlyphLive" => from_registry(GLYPH_SUBKEY, false).unwrap_or_default(),
        "GlyphPTS" => from_registry(GLYPH_PTS_SUBKEY, false).unwrap_or_default(),
        "CustomLive" => custom_game_dir(custom_live, "Live"),
        "CustomPTS" => custom_game_dir(custom_pts, "PTS"),
        other => {
            return Err(i18n::tf("err.unknownTarget", &[other.to_string()]));
        }
    };

    if !detected.is_empty() && validate_game_dir(&detected) {
        return Ok((detected, via_of(id).to_string()));
    }
    if let Some(dir) = native::running_game_dir(&GAME_PROCESS_NAMES) {
        return Ok((dir.to_string_lossy().to_string(), VIA_PROCESS.to_string()));
    }
    Err(i18n::tf("err.dirNotFound", &[target_label_id(id)]))
}

/// 目标 id → 当前界面语言的显示名(未知 id 原样返回)
pub fn target_label_id(id: &str) -> String {
    i18n::lookup(&format!("target.{id}")).unwrap_or_else(|| id.to_string())
}

/// 游戏是否运行中
pub fn is_game_running() -> bool {
    native::is_running(&GAME_PROCESS_NAMES)
}

/// 结束游戏并等待退出
pub fn kill_game() -> bool {
    native::kill_processes(&GAME_PROCESS_NAMES)
}

/// 运行中游戏目录
pub fn running_game_dir() -> Option<String> {
    native::running_game_dir(&GAME_PROCESS_NAMES).map(|p| p.to_string_lossy().to_string())
}

/// 路径大小写不敏感比较
pub fn same_path(a: &str, b: &str) -> bool {
    eq_fold(
        a.trim().replace('/', "\\").trim_end_matches('\\'),
        b.trim().replace('/', "\\").trim_end_matches('\\'),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("trovepal-gamedir-{tag}-{}", std::process::id()))
    }

    /// 对齐 Avalonia 版：Trove.exe 或 Trove_x64.exe 任一存在都算有效目录。
    #[test]
    fn validate_accepts_either_client_exe() {
        let dir = temp_dir("validate");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let s = dir.to_string_lossy().to_string();
        assert!(!validate_game_dir(&s));

        std::fs::write(dir.join("Trove.exe"), b"").unwrap();
        assert!(validate_game_dir(&s));

        std::fs::remove_file(dir.join("Trove.exe")).unwrap();
        assert!(!validate_game_dir(&s));

        std::fs::write(dir.join("Trove_x64.exe"), b"").unwrap();
        assert!(validate_game_dir(&s));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 本机注册表探测：`Glyph` 启动器根 + `Glyph Trove` Live（默认忽略）。
    #[test]
    #[ignore = "依赖本机 Glyph 安装"]
    fn live_glyph_registry_paths() {
        let launcher = detect_glyph_launcher().expect("Glyph launcher");
        let live = detect_glyph().expect("Glyph Trove Live");
        println!("launcher={} live={live}", launcher.display());
        assert!(launcher.ends_with("GlyphClientApp.exe"));
        assert!(validate_game_dir(&live));
    }

    /// 选择 Glyph 安装根 → 命中 `Games\Trove\Live`；再上一层也靠向下搜索找到。
    #[test]
    fn resolve_under_glyph_root_and_parent() {
        let root = temp_dir("under-glyph");
        let _ = std::fs::remove_dir_all(&root);
        let glyph = root.join("Glyph");
        let live = glyph.join("Games").join("Trove").join("Live");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("Trove_x64.exe"), b"").unwrap();

        // Glyph 安装根
        let (dir, variant) = resolve_game_dir_under(&glyph.to_string_lossy()).expect("glyph root");
        assert_eq!(variant, "Live");
        assert_eq!(Path::new(&dir), live.as_path());

        // 再上一层（深度 4 的向下搜索）
        let (dir2, variant2) =
            resolve_game_dir_under(&root.to_string_lossy()).expect("parent search");
        assert_eq!(variant2, "Live");
        assert_eq!(Path::new(&dir2), live.as_path());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// PTS 目录可被解析；空目录/不存在目录返回 None。
    #[test]
    fn resolve_under_pts_and_invalid() {
        let root = temp_dir("under-pts");
        let _ = std::fs::remove_dir_all(&root);
        let pts = root.join("Games").join("Trove").join("PTS");
        std::fs::create_dir_all(&pts).unwrap();
        std::fs::write(pts.join("Trove.exe"), b"").unwrap();

        let (dir, variant) = resolve_game_dir_under(&root.to_string_lossy()).expect("pts root");
        assert_eq!(variant, "PTS");
        assert_eq!(Path::new(&dir), pts.as_path());

        let empty = temp_dir("under-empty");
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        assert!(resolve_game_dir_under(&empty.to_string_lossy()).is_none());
        assert!(resolve_game_dir_under(&empty.join("nope").to_string_lossy()).is_none());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&empty);
    }
}
