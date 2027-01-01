//! 启动与反作弊（XIGNCODE3）一键自检（只读、无需安装 Procmon 等外部工具）。
//!
//! 覆盖常见「Glyph 点游玩无反应 / 拉不起 Trove_x64.exe」根因：
//! - 关键程序与服务文件是否存在（含 `xldr_Trove_GL_loader_x64.exe` 是否为转发器大小）
//! - `RUNASADMIN` 兼容标记（`Trove_x64.exe` 误勾管理员 / `GlyphClientApp.exe` 未勾）
//! - `xldr_trove_gl` 服务状态与 System 日志 `Event ID 7023 / 0xE0191020`
//! - 常见高嫌疑冲突内核驱动（`ACE-BOOT`、`RTCore64`、`MessageTransfer` 等）
//! - `HVCI`（内存完整性）、`UseSteam` 与 Steam 运行状态
//! - `xigncode.log` 与近期 `GlyphClient.*.log` 启动时间戳（自动过滤无害的 `win32.exe` 提示）

use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 单项检查状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchCheckStatus {
    Ok,
    Warn,
    Fail,
    Info,
}

impl LaunchCheckStatus {
    pub fn tag(self) -> &'static str {
        match self {
            LaunchCheckStatus::Ok => "OK",
            LaunchCheckStatus::Warn => "WARN",
            LaunchCheckStatus::Fail => "FAIL",
            LaunchCheckStatus::Info => "INFO",
        }
    }
}

/// 单项检查结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCheckItem {
    pub id: String,
    pub title: String,
    pub status: LaunchCheckStatus,
    pub detail: String,
    pub hint: Option<String>,
}

/// 一次完整的启动与反作弊自检报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchDiagReport {
    pub generated_at: String,
    pub game_dir: String,
    pub glyph_root: Option<String>,
    pub items: Vec<LaunchCheckItem>,
}

impl LaunchDiagReport {
    pub fn has_fail(&self) -> bool {
        self.items.iter().any(|i| i.status == LaunchCheckStatus::Fail)
    }

    pub fn has_warn(&self) -> bool {
        self.items.iter().any(|i| i.status == LaunchCheckStatus::Warn)
    }

    pub fn to_report_text(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str(&format!(
            "=== TrovePal 无法启动游戏自检 ({}) ===\n",
            self.generated_at
        ));
        out.push_str(&format!("game_dir: {}\n", self.game_dir));
        out.push_str(&format!(
            "glyph_root: {}\n\n",
            self.glyph_root.as_deref().unwrap_or("(未找到)")
        ));
        for item in &self.items {
            out.push_str(&format!(
                "[{}] {}：{}\n",
                item.status.tag(),
                item.title,
                item.detail
            ));
            if let Some(hint) = item.hint.as_deref().filter(|s| !s.is_empty()) {
                out.push_str(&format!("       建议：{hint}\n"));
            }
        }
        out
    }
}

/// 高嫌疑冲突内核驱动列表（名称大小写不敏感）。
const CONFLICT_DRIVERS: &[(&str, &str)] = &[
    ("ACE-BOOT", "腾讯 ACE 反作弊"),
    ("RTCore64", "MSI Afterburner（微星小飞机）"),
    ("MessageTransfer", "完美世界竞技平台"),
    ("wxrjsqxyz", "加速器/网络驱动"),
    ("kodriversys", "旧版 Win 7 DDK 驱动"),
    ("mxnetfilter", "旧版 Win 7 DDK 过滤驱动"),
    ("nftchopix", "旧版 Win 7 DDK 过滤驱动"),
    ("tmnetfilter", "旧版 Win 7 DDK 过滤驱动"),
    ("Ld9BoxSup", "雷电模拟器 9"),
    ("RvNetMP60", "Radmin VPN 虚拟网卡"),
];

/// 执行一次只读的启动与反作弊自检。
pub fn run(game_dir: &str) -> LaunchDiagReport {
    let generated_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let glyph_root = resolve_glyph_root(game_dir);
    let mut items = Vec::new();

    items.push(check_executables(game_dir, glyph_root.as_deref()));
    #[cfg(windows)]
    {
        items.push(check_runasadmin());
        items.push(check_xldr_service());
        items.push(check_xigncode_event_errors());
        items.push(check_app_crash_events());
        items.push(check_conflict_drivers());
        items.push(check_hvci());
    }
    items.push(check_glyph_cfg(glyph_root.as_deref()));
    items.push(check_xigncode_log(game_dir));
    items.push(check_glyph_log(glyph_root.as_deref()));

    LaunchDiagReport {
        generated_at,
        game_dir: game_dir.to_string(),
        glyph_root: glyph_root.map(|p| p.to_string_lossy().to_string()),
        items,
    }
}

fn resolve_glyph_root(game_dir: &str) -> Option<PathBuf> {
    if !game_dir.trim().is_empty() {
        if let Some(launcher) = crate::launch::resolve_launcher(game_dir) {
            return launcher.parent().map(Path::to_path_buf);
        }
    }
    crate::gamedir::detect_glyph_launcher().and_then(|p| p.parent().map(Path::to_path_buf))
}

fn check_executables(game_dir: &str, glyph_root: Option<&Path>) -> LaunchCheckItem {
    let live = Path::new(game_dir);
    let glyph_exe = glyph_root.map(|r| r.join("GlyphClientApp.exe"));
    let xldr_exe = live.join("xldr_Trove_GL_loader_x64.exe");
    let trove_exe = live.join("Trove_x64.exe");

    let mut parts = Vec::new();
    let mut missing = Vec::new();
    let mut custom_loader = false;

    match &glyph_exe {
        Some(p) if p.is_file() => {
            parts.push(format!("GlyphClientApp.exe ({})", fmt_size(p)));
        }
        _ => missing.push("GlyphClientApp.exe"),
    }
    if xldr_exe.is_file() {
        let sz = std::fs::metadata(&xldr_exe).map(|m| m.len()).unwrap_or(0);
        if sz > 0 && sz < 1024 * 1024 {
            custom_loader = true;
            parts.push(format!(
                "xldr_Trove_GL_loader_x64.exe ({}，非官方大体积加载器)",
                fmt_size(&xldr_exe)
            ));
        } else {
            parts.push(format!("xldr_Trove_GL_loader_x64.exe ({})", fmt_size(&xldr_exe)));
        }
    } else {
        missing.push("xldr_Trove_GL_loader_x64.exe");
    }
    if trove_exe.is_file() {
        parts.push(format!("Trove_x64.exe ({})", fmt_size(&trove_exe)));
    } else {
        missing.push("Trove_x64.exe");
    }

    if !missing.is_empty() {
        return LaunchCheckItem {
            id: "exes".into(),
            title: "核心启动文件".into(),
            status: LaunchCheckStatus::Fail,
            detail: format!("缺失：{}", missing.join("、")),
            hint: Some("请在 Steam 或 Glyph 中校验游戏文件完整性。".into()),
        };
    }

    let status = if custom_loader {
        LaunchCheckStatus::Info
    } else {
        LaunchCheckStatus::Ok
    };
    let hint = custom_loader.then(|| {
        "检测到小体积加载器（可能是自定义转发器）；若校验或更新后失效，请重点排查下方的 0xE0191020 或冲突驱动。".into()
    });
    LaunchCheckItem {
        id: "exes".into(),
        title: "核心启动文件".into(),
        status,
        detail: parts.join(" | "),
        hint,
    }
}

#[cfg(windows)]
fn check_runasadmin() -> LaunchCheckItem {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    let mut trove_admin = Vec::new();
    let mut glyph_admin = Vec::new();
    let subkey = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers";

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let Ok(key) = RegKey::predef(root).open_subkey(subkey) else {
            continue;
        };
        for item in key.enum_values().flatten() {
            let name = item.0;
            let val = key.get_value::<String, _>(&name).unwrap_or_default();
            if !val.to_ascii_uppercase().contains("RUNASADMIN") {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if lower.ends_with("\\trove_x64.exe") {
                trove_admin.push(name);
            } else if lower.ends_with("\\glyphclientapp.exe") {
                glyph_admin.push(name);
            }
        }
    }

    if !trove_admin.is_empty() {
        return LaunchCheckItem {
            id: "runasadmin".into(),
            title: "管理员兼容标记".into(),
            status: LaunchCheckStatus::Warn,
            detail: format!("Trove_x64.exe 勾选了 RUNASADMIN（{}）", trove_admin.join(", ")),
            hint: Some("仅建议保留 GlyphClientApp.exe 以管理员运行，取消 Trove_x64.exe 的管理员兼容勾选。".into()),
        };
    }

    if glyph_admin.is_empty() {
        return LaunchCheckItem {
            id: "runasadmin".into(),
            title: "管理员兼容标记".into(),
            status: LaunchCheckStatus::Warn,
            detail: "GlyphClientApp.exe 未配置 RUNASADMIN".into(),
            hint: Some("如从 Glyph 启动无反应，可在 GlyphClientApp.exe 属性→兼容性中勾选「以管理员身份运行」。".into()),
        };
    }

    LaunchCheckItem {
        id: "runasadmin".into(),
        title: "管理员兼容标记".into(),
        status: LaunchCheckStatus::Ok,
        detail: "GlyphClientApp.exe 已设为管理员，Trove_x64.exe 未多余勾选".into(),
        hint: None,
    }
}

#[cfg(windows)]
fn check_xldr_service() -> LaunchCheckItem {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let svc_exe = Path::new(r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe");
    let exe_info = if svc_exe.is_file() {
        format!("存在（{}）", fmt_size(svc_exe))
    } else {
        "缺失".to_string()
    };

    let reg = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Services\xldr_trove_gl");
    let (status, detail, hint) = match reg {
        Ok(k) => {
            let start: u32 = k.get_value("Start").unwrap_or(99);
            let start_label = match start {
                2 => "自动",
                3 => "手动",
                4 => "禁用",
                _ => "未知",
            };
            if start == 4 {
                (
                    LaunchCheckStatus::Warn,
                    format!("服务已注册但被禁用；xldr_trove_gl.exe {exe_info}"),
                    Some("将服务启动类型改回「手动」后重试。".to_string()),
                )
            } else if !svc_exe.is_file() {
                (
                    LaunchCheckStatus::Warn,
                    format!("服务已注册（{start_label}），但 xldr_trove_gl.exe 缺失"),
                    Some("通过官方启动流程重装反作弊组件，或检查杀软隔离区。".to_string()),
                )
            } else {
                (
                    LaunchCheckStatus::Ok,
                    format!("服务已注册（{start_label}），xldr_trove_gl.exe {exe_info}"),
                    None,
                )
            }
        }
        Err(_) => (
            LaunchCheckStatus::Info,
            format!("xldr_trove_gl 服务尚未注册；xldr_trove_gl.exe {exe_info}"),
            Some("首次由官方加载器启动时会自动注册该服务。".to_string()),
        ),
    };

    LaunchCheckItem {
        id: "xldr_service".into(),
        title: "XIGNCODE3 服务组件".into(),
        status,
        detail,
        hint,
    }
}

#[cfg(windows)]
fn check_xigncode_event_errors() -> LaunchCheckItem {
    let Some(errors) = query_xldr_7023_errors(86_400) else {
        return LaunchCheckItem {
            id: "xigncode_event".into(),
            title: "系统日志服务报错".into(),
            status: LaunchCheckStatus::Warn,
            detail: "Windows 事件日志读取失败，次数未知".into(),
            hint: None,
        };
    };
    if !errors.is_empty() {
        let code_summary = format_code_counts(&errors);
        return LaunchCheckItem {
            id: "xigncode_event".into(),
            title: "系统日志服务报错".into(),
            status: LaunchCheckStatus::Fail,
            detail: format!(
                "近 24 小时捕获 {} 次 xldr_trove_gl 停止报错：{}",
                errors.len(),
                code_summary
            ),
            hint: Some(
                "请与本次抓拍时间和服务退出码对照，历史报错无法单独确定原因。".into(),
            ),
        };
    }

    LaunchCheckItem {
        id: "xigncode_event".into(),
        title: "系统日志服务报错".into(),
        status: LaunchCheckStatus::Ok,
        detail: "近 24 小时未发现 xldr_trove_gl 服务 7023 报错".into(),
        hint: None,
    }
}

#[cfg(windows)]
fn check_app_crash_events() -> LaunchCheckItem {
    let Some(crashes) = query_app_crash_events(86_400) else {
        return LaunchCheckItem {
            id: "app_crash".into(),
            title: "应用程序崩溃日志".into(),
            status: LaunchCheckStatus::Warn,
            detail: "Windows 事件日志读取失败，次数未知".into(),
            hint: None,
        };
    };
    if crashes.is_empty() {
        return LaunchCheckItem {
            id: "app_crash".into(),
            title: "应用程序崩溃日志".into(),
            status: LaunchCheckStatus::Ok,
            detail: "近 24 小时未发现 Trove/Glyph/加载器崩溃（Event ID 1000）".into(),
            hint: None,
        };
    }
    let preview = crashes.iter().take(3).cloned().collect::<Vec<_>>().join("；");
    LaunchCheckItem {
        id: "app_crash".into(),
        title: "应用程序崩溃日志".into(),
        status: LaunchCheckStatus::Fail,
        detail: format!("近 24 小时捕获 {} 次崩溃：{preview}", crashes.len()),
        hint: Some("常见异常码：0xc000007b/0xc0000135 多为运行库缺失，0xc0000005 多为注入/覆盖层/Mod 冲突。".into()),
    }
}

#[cfg(windows)]
fn query_xldr_7023_errors(window_secs: u64) -> Option<Vec<String>> {
    let ms = window_secs.saturating_mul(1000).max(10_000);
    let query = format!(
        "*[System[Provider[@Name='Service Control Manager'] and EventID=7023 and TimeCreated[timediff(@SystemTime) <= {ms}]]]"
    );
    let Ok(out) = std::process::Command::new("wevtutil")
        .args(["qe", "System", &format!("/q:{query}"), "/f:text", "/rd:true", "/c:25"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return None;
    };
    if !out.status.success() {
        return None;
    }
    let text = decode_cmd_output(&out.stdout);
    Some(extract_xldr_7023_codes(&text))
}

#[cfg(windows)]
fn query_app_crash_events(window_secs: u64) -> Option<Vec<String>> {
    let ms = window_secs.saturating_mul(1000).max(10_000);
    let query = format!(
        "*[System[Provider[@Name='Application Error'] and EventID=1000 and TimeCreated[timediff(@SystemTime) <= {ms}]]]"
    );
    let Ok(out) = std::process::Command::new("wevtutil")
        .args(["qe", "Application", &format!("/q:{query}"), "/f:text", "/rd:true", "/c:25"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return None;
    };
    if !out.status.success() {
        return None;
    }
    let text = decode_cmd_output(&out.stdout);
    Some(extract_app_1000_crashes(&text))
}

/// 动态提取 `Service Control Manager` Event ID 7023 中与 `xldr_trove_gl` 相关的错误码。
fn extract_xldr_7023_codes(text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    for block in text.split("Event[") {
        let lower = block.to_ascii_lowercase();
        if !lower.contains("xigncode3 for trove_gl") && !lower.contains("xldr_trove_gl") {
            continue;
        }
        if let Some(code) = extract_error_code(block) {
            codes.push(code);
        } else {
            codes.push("未知错误码".to_string());
        }
    }
    codes
}

fn extract_error_code(block: &str) -> Option<String> {
    // 优先匹配 Windows 中文/英文服务事件里的 `%%3759738912`
    if let Some(idx) = block.find("%%") {
        let digits: String = block[idx + 2..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(val) = digits.parse::<u32>() {
            return Some(format!("0x{val:08X} ({val})"));
        }
    }
    // 兜底匹配 `0xXXXXXXXX`
    let lower = block.to_ascii_lowercase();
    if let Some(idx) = lower.find("0x") {
        let hex: String = block[idx + 2..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if (4..=8).contains(&hex.len()) {
            if let Ok(val) = u32::from_str_radix(&hex, 16) {
                return Some(format!("0x{val:08X} ({val})"));
            }
        }
    }
    None
}

fn format_code_counts(codes: &[String]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for c in codes {
        if let Some(entry) = counts.iter_mut().find(|(k, _)| k == c) {
            entry.1 += 1;
        } else {
            counts.push((c.clone(), 1));
        }
    }
    counts
        .into_iter()
        .map(|(k, n)| if n > 1 { format!("{k} ×{n}") } else { k })
        .collect::<Vec<_>>()
        .join("、")
}

/// 动态提取 `Application Error` Event ID 1000 中与 Trove/Glyph/xldr 相关的崩溃摘要。
fn extract_app_1000_crashes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for block in text.split("Event[") {
        let lower = block.to_ascii_lowercase();
        if !lower.contains("trove_x64.exe")
            && !lower.contains("glyphclientapp.exe")
            && !lower.contains("xldr_trove")
            && !lower.contains("xigncode")
        {
            continue;
        }
        let app = extract_kv_value(block, &["错误应用程序名称:", "Faulting application name:"])
            .unwrap_or_else(|| "未知程序".into());
        let module = extract_kv_value(block, &["错误模块名称:", "Faulting module name:"]);
        let code = extract_kv_value(block, &["异常代码:", "Exception code:"]);
        let mut parts = vec![app];
        if let Some(m) = module {
            parts.push(format!("模块 {m}"));
        }
        if let Some(c) = code {
            parts.push(format!("异常码 {c}"));
        }
        out.push(parts.join(" "));
    }
    out
}

fn extract_kv_value(block: &str, labels: &[&str]) -> Option<String> {
    for label in labels {
        if let Some(idx) = block.find(label) {
            let rest = &block[idx + label.len()..];
            let val = rest
                .split([',', '\r', '\n'])
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            return Some(val.to_string());
        }
    }
    None
}

#[cfg(windows)]
fn check_conflict_drivers() -> LaunchCheckItem {
    let output = std::process::Command::new("sc")
        .args(["query", "type=", "driver", "state=", "active"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let Ok(out) = output else {
        return LaunchCheckItem {
            id: "conflict_drivers".into(),
            title: "高嫌疑冲突内核驱动".into(),
            status: LaunchCheckStatus::Info,
            detail: "无法枚举活动驱动（sc query 失败）".into(),
            hint: None,
        };
    };

    let text = decode_cmd_output(&out.stdout);
    let found = match_conflict_drivers(&text);
    if found.is_empty() {
        return LaunchCheckItem {
            id: "conflict_drivers".into(),
            title: "高嫌疑冲突内核驱动".into(),
            status: LaunchCheckStatus::Ok,
            detail: "未检测到已知高嫌疑冲突驱动".into(),
            hint: None,
        };
    }

    LaunchCheckItem {
        id: "conflict_drivers".into(),
        title: "高嫌疑冲突内核驱动".into(),
        status: LaunchCheckStatus::Warn,
        detail: format!("正在运行 {} 个：{}", found.len(), found.join("、")),
        hint: Some("若遇到 0xE0191020，请先退出对应软件或禁用自启并重启电脑（内核驱动只关软件不会卸载）。".into()),
    }
}

fn match_conflict_drivers(sc_output: &str) -> Vec<String> {
    let active: Vec<String> = sc_output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("SERVICE_NAME:")
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .collect();
    CONFLICT_DRIVERS
        .iter()
        .filter(|(name, _)| active.iter().any(|a| a == &name.to_ascii_lowercase()))
        .map(|(name, label)| format!("{name}（{label}）"))
        .collect()
}

#[cfg(windows)]
fn check_hvci() -> LaunchCheckItem {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let hvci: Option<u32> = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity")
        .ok()
        .and_then(|k| k.get_value("Enabled").ok());
    let vul: Option<u32> = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\CI\Config")
        .ok()
        .and_then(|k| k.get_value("VulnerableDriverBlocklistEnable").ok());

    let hvci_s = match hvci {
        Some(1) => "开启",
        Some(0) => "关闭",
        _ => "未设置",
    };
    let vul_s = match vul {
        Some(1) => "开启",
        Some(0) => "关闭",
        _ => "未设置",
    };
    LaunchCheckItem {
        id: "hvci".into(),
        title: "内存完整性 (HVCI)".into(),
        status: LaunchCheckStatus::Info,
        detail: format!("内存完整性：{hvci_s} | 易受攻击驱动阻止列表：{vul_s}"),
        hint: None,
    }
}

fn check_glyph_cfg(glyph_root: Option<&Path>) -> LaunchCheckItem {
    let Some(cfg_path) = glyph_root.map(|r| r.join("GlyphClient.cfg")) else {
        return LaunchCheckItem {
            id: "glyph_cfg".into(),
            title: "Glyph 配置与 Steam".into(),
            status: LaunchCheckStatus::Info,
            detail: "未找到 Glyph 目录，跳过配置读取".into(),
            hint: None,
        };
    };
    let Ok(content) = std::fs::read_to_string(&cfg_path) else {
        return LaunchCheckItem {
            id: "glyph_cfg".into(),
            title: "Glyph 配置与 Steam".into(),
            status: LaunchCheckStatus::Info,
            detail: "未找到 GlyphClient.cfg".into(),
            hint: None,
        };
    };
    let use_steam = content
        .lines()
        .find_map(|l| l.trim().strip_prefix("UseSteam="))
        .unwrap_or("?");
    let steam_running = crate::native::is_running(&["steam.exe"]);
    if use_steam == "1" && !steam_running {
        return LaunchCheckItem {
            id: "glyph_cfg".into(),
            title: "Glyph 配置与 Steam".into(),
            status: LaunchCheckStatus::Warn,
            detail: "UseSteam=1，但 Steam 未在运行".into(),
            hint: Some("若用 Steam 登录请先启动 Steam；若用邮箱登录可改为 UseSteam=0。".into()),
        };
    }
    LaunchCheckItem {
        id: "glyph_cfg".into(),
        title: "Glyph 配置与 Steam".into(),
        status: LaunchCheckStatus::Ok,
        detail: format!(
            "UseSteam={use_steam} | Steam 运行中：{}",
            if steam_running { "是" } else { "否" }
        ),
        hint: None,
    }
}

fn check_xigncode_log(game_dir: &str) -> LaunchCheckItem {
    let xlog = Path::new(game_dir)
        .join("XIGNCODE")
        .join("Client")
        .join("1__live")
        .join("xigncode.log");
    match std::fs::metadata(&xlog) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .map(fmt_system_time)
                .unwrap_or_else(|_| "未知".into());
            LaunchCheckItem {
                id: "xigncode_log".into(),
                title: "XIGNCODE3 日志".into(),
                status: LaunchCheckStatus::Ok,
                detail: format!("最后写入：{modified}（{} 字节）", meta.len()),
                hint: None,
            }
        }
        Err(_) => LaunchCheckItem {
            id: "xigncode_log".into(),
            title: "XIGNCODE3 日志".into(),
            status: LaunchCheckStatus::Warn,
            detail: "未找到 XIGNCODE\\Client\\1__live\\xigncode.log".into(),
            hint: Some("若反复点启动仍不生成此文件，说明反作弊在写日志前就已退出。".into()),
        },
    }
}

fn check_glyph_log(glyph_root: Option<&Path>) -> LaunchCheckItem {
    let Some(logs_dir) = glyph_root.map(|r| r.join("Logs")) else {
        return LaunchCheckItem {
            id: "glyph_log".into(),
            title: "近期 Glyph 启动记录".into(),
            status: LaunchCheckStatus::Info,
            detail: "未找到 Glyph Logs 目录".into(),
            hint: None,
        };
    };
    let latest = std::fs::read_dir(&logs_dir)
        .ok()
        .and_then(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                    n.starts_with("glyphclient.") && n.ends_with(".log")
                })
                .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
        });
    let Some(entry) = latest else {
        return LaunchCheckItem {
            id: "glyph_log".into(),
            title: "近期 Glyph 启动记录".into(),
            status: LaunchCheckStatus::Info,
            detail: "Logs 目录下暂无 GlyphClient.*.log".into(),
            hint: None,
        };
    };
    let bytes = std::fs::read(entry.path()).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let last_launch = text
        .lines()
        .rev()
        .find(|l| l.contains("launch game: start"))
        .map(|l| l.trim().to_string());
    match last_launch {
        Some(line) => LaunchCheckItem {
            id: "glyph_log".into(),
            title: "近期 Glyph 启动记录".into(),
            status: LaunchCheckStatus::Ok,
            detail: format!("{} | {line}", entry.file_name().to_string_lossy()),
            hint: Some("提示：日志中常见的 win32.exe 权限报错为历史残留，不影响 x64 启动。".into()),
        },
        None => LaunchCheckItem {
            id: "glyph_log".into(),
            title: "近期 Glyph 启动记录".into(),
            status: LaunchCheckStatus::Info,
            detail: format!("{} 中暂无 launch game 记录", entry.file_name().to_string_lossy()),
            hint: None,
        },
    }
}

fn fmt_size(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(m) if m.len() >= 1024 * 1024 => {
            format!("{:.2} MB", m.len() as f64 / (1024.0 * 1024.0))
        }
        Ok(m) => format!("{:.1} KB", m.len() as f64 / 1024.0),
        Err(_) => "?".into(),
    }
}

fn fmt_system_time(t: SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

#[cfg(windows)]
fn decode_cmd_output(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::GBK.decode(bytes);
    cow.into_owned()
}


mod etw;
pub use etw::*;
#[cfg(windows)]
mod timeline;

#[cfg(test)]
mod tests;
