//! 单实例转交与 `trovepal://` 协议唤起。
//!
//! 第二个实例不能直接操作第一个实例的界面，所以走「约定文件」：
//!
//! ```text
//!   实例 B 启动 → 互斥体已被 A 持有
//!     ├─ 解析命令行里的页面目标（trovepal://mods 或 --page=mods）
//!     ├─ 写 %LOCALAPPDATA%\TrovePalTools\nav-pending.txt
//!     └─ 立刻退出
//!   实例 A 的 400ms 时钟 → take_pending() 读到目标 → 显示窗口并切页
//! ```
//!
//! 协议注册写在 HKCU，不需要管理员权限；安装器已经写过一次时重复写也无害。

use std::io;
use std::path::PathBuf;

/// 协议名（`trovepal://mods`）。
pub const SCHEME: &str = "trovepal";

/// 单实例互斥体名。与 Wails/tauri 版不同名，三版可以并存调试。
pub const INSTANCE_MUTEX: &str = "TrovePalToolsGpuiSingleInstance";

fn nav_file() -> io::Result<PathBuf> {
    let dir = crate::appdata::ensure()?;
    Ok(dir.join("nav-pending.txt"))
}

fn auth_callback_file() -> io::Result<PathBuf> {
    let dir = crate::appdata::ensure()?;
    Ok(dir.join("auth-pending.txt"))
}

/// 浏览器授权回调载荷（`trovepal://auth-callback?code=...&state=...`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopAuthCallback {
    pub code: String,
    pub state: String,
}

/// 从命令行参数中解析 `trovepal://auth-callback?code=...&state=...`。
pub fn auth_callback_from_args(args: &[String]) -> Option<DesktopAuthCallback> {
    let prefix = format!("{SCHEME}://auth-callback");
    for a in args {
        let trimmed = a.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with(&prefix) {
            continue;
        }
        let Some((_, query)) = trimmed.split_once('?') else {
            continue;
        };
        let mut code = None;
        let mut state = None;
        for pair in query.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let decoded = percent_decode(v);
            match k {
                "code" if !decoded.is_empty() && decoded.len() <= 200 => code = Some(decoded),
                "state" if !decoded.is_empty() && decoded.len() <= 128 => state = Some(decoded),
                _ => {}
            }
        }
        if let (Some(c), Some(s)) = (code, state) {
            return Some(DesktopAuthCallback { code: c, state: s });
        }
    }
    None
}

/// 将桌面授权回调交给已运行实例（仅写临时文件，读后即删，绝不落日志）。
pub fn handoff_auth_callback(cb: &DesktopAuthCallback) -> io::Result<()> {
    let path = auth_callback_file()?;
    let tmp = path.with_extension("tmp");
    let payload = format!("{}\n{}", cb.code, cb.state);
    std::fs::write(&tmp, payload)?;
    std::fs::rename(&tmp, &path)
}

/// 读走待处理的桌面授权回调（读到即删）。
pub fn take_pending_auth_callback() -> Option<DesktopAuthCallback> {
    let path = auth_callback_file().ok()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let mut lines = text.lines();
    let code = lines.next()?.trim().to_string();
    let state = lines.next()?.trim().to_string();
    if code.is_empty() || state.is_empty() {
        None
    } else {
        Some(DesktopAuthCallback { code, state })
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 从命令行参数里取页面目标（`main` / `launch` / `mods` / `catalog` / `settings` / `feedback` / `about`）。
pub fn page_from_args(args: &[String]) -> Option<String> {
    const PAGES: [&str; 7] = ["main", "launch", "mods", "catalog", "settings", "feedback", "about"];
    for a in args {
        let lower = a.to_lowercase();
        // trovepal://mods  与  trovepal://mods/xxx 都认
        if let Some(rest) = lower.strip_prefix(&format!("{SCHEME}://")) {
            let head = rest.trim_end_matches('/').split('/').next().unwrap_or("");
            let head = head.split('?').next().unwrap_or("");
            if PAGES.contains(&head) {
                return Some(head.to_string());
            }
        }
        for p in PAGES {
            if lower == format!("--page={p}") || lower == format!("--page={p}/") {
                return Some(p.to_string());
            }
        }
    }
    None
}

/// 把导航目标交给已经运行的实例。`None` 表示只把窗口叫到前台。
pub fn handoff(page: Option<&str>) -> io::Result<()> {
    let path = nav_file()?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, page.unwrap_or("main"))?;
    // rename 保证 A 侧不会读到半截内容
    std::fs::rename(&tmp, &path)
}

/// 读走待处理的导航目标（读到即删）。
pub fn take_pending() -> Option<String> {
    let path = nav_file().ok()?;
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let t = text.trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

/// 注册 `trovepal://` 协议到 HKCU。失败不影响启动（用户可能没有写权限）。
pub fn register_protocol() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let base = format!("Software\\Classes\\{SCHEME}");
    crate::native::write_hkcu_string(&base, Some(""), &format!("URL:{SCHEME}"))?;
    crate::native::write_hkcu_string(&base, Some("URL Protocol"), "")?;
    let cmd_path = format!("{base}\\shell\\open\\command");
    crate::native::write_hkcu_string(
        &cmd_path,
        Some(""),
        &format!("\"{}\" \"%1\"", exe.display()),
    )?;
    // 顺带把图标指过去，协议选择器里不会显示成空白
    let icon = format!("\"{}\",0", exe.display());
    let _ = crate::native::write_hkcu_string(&base, Some("DefaultIcon"), &icon);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_protocol_url() {
        assert_eq!(
            page_from_args(&args(&["trovepal://mods"])).as_deref(),
            Some("mods")
        );
        assert_eq!(
            page_from_args(&args(&["trovepal://settings/"])).as_deref(),
            Some("settings")
        );
        assert_eq!(
            page_from_args(&args(&["--tray", "trovepal://about?x=1"])).as_deref(),
            Some("about")
        );
        assert_eq!(
            page_from_args(&args(&["trovepal://feedback"])).as_deref(),
            Some("feedback")
        );
    }

    #[test]
    fn parses_page_flag() {
        assert_eq!(
            page_from_args(&args(&["--page=mods"])).as_deref(),
            Some("mods")
        );
        assert_eq!(
            page_from_args(&args(&["--page=catalog"])).as_deref(),
            Some("catalog")
        );
        assert_eq!(
            page_from_args(&args(&["--page=feedback"])).as_deref(),
            Some("feedback")
        );
        assert_eq!(page_from_args(&args(&["--page=nope"])), None);
        assert_eq!(page_from_args(&args(&["--tray"])), None);
    }

    #[test]
    fn parses_auth_callback_url() {
        let cb = auth_callback_from_args(&args(&[
            "trovepal://auth-callback?code=abc_123-XYZ&state=st_456",
        ]))
        .expect("should parse auth-callback");
        assert_eq!(cb.code, "abc_123-XYZ");
        assert_eq!(cb.state, "st_456");

        assert!(auth_callback_from_args(&args(&["trovepal://auth-callback?code=only"])).is_none());
    }
}
