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
    let errors = query_xldr_7023_errors(86_400);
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
                "反作弊服务异常停止导致拉不起游戏；建议重点查看下方崩溃/环境项或将错误码提交给官方客服。".into(),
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
    let crashes = query_app_crash_events(86_400);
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
fn query_xldr_7023_errors(window_secs: u64) -> Vec<String> {
    let ms = window_secs.saturating_mul(1000).max(10_000);
    let query = format!(
        "*[System[Provider[@Name='Service Control Manager'] and EventID=7023 and TimeCreated[timediff(@SystemTime) <= {ms}]]]"
    );
    let Ok(out) = std::process::Command::new("wevtutil")
        .args(["qe", "System", "/q:", &query, "/f:text", "/rd:true", "/c:25"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = decode_cmd_output(&out.stdout);
    extract_xldr_7023_codes(&text)
}

#[cfg(windows)]
fn query_app_crash_events(window_secs: u64) -> Vec<String> {
    let ms = window_secs.saturating_mul(1000).max(10_000);
    let query = format!(
        "*[System[Provider[@Name='Application Error'] and EventID=1000 and TimeCreated[timediff(@SystemTime) <= {ms}]]]"
    );
    let Ok(out) = std::process::Command::new("wevtutil")
        .args(["qe", "Application", "/q:", &query, "/f:text", "/rd:true", "/c:25"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
    else {
        return Vec::new();
    };
    let text = decode_cmd_output(&out.stdout);
    extract_app_1000_crashes(&text)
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

/// 一次 ETW 动态抓拍结果（免装 Procmon64，使用 Windows 内置 logman + tracerpt）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EtwCaptureResult {
    pub captured_at: String,
    pub duration_secs: u64,
    #[serde(default)]
    pub stop_reason: String,
    #[serde(default)]
    pub conclusion: String,
    pub total_events: usize,
    pub matched_events: usize,
    pub error: Option<String>,
    pub lines: Vec<String>,
}

impl EtwCaptureResult {
    pub fn to_report_text(&self) -> String {
        let mut out = String::with_capacity(2048);
        out.push_str(&format!(
            "=== TrovePal 启动过程抓拍 ({}, {}s) ===\n",
            self.captured_at, self.duration_secs
        ));
        if !self.stop_reason.is_empty() {
            out.push_str(&format!("结束原因: {}\n", self.stop_reason));
        }
        if !self.conclusion.is_empty() {
            out.push_str(&format!("结论: {}\n", self.conclusion));
        }
        out.push_str(&format!(
            "总事件: {} | 命中反作弊/游戏相关: {}\n",
            self.total_events, self.matched_events
        ));
        if let Some(err) = self.error.as_deref() {
            out.push_str(&format!("错误: {err}\n"));
        }
        out.push('\n');
        for line in &self.lines {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}

#[cfg(windows)]
struct EtwSessionGuard {
    session: String,
    active: bool,
}

#[cfg(windows)]
impl Drop for EtwSessionGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::process::Command::new("logman")
                .args(["stop", &self.session, "-ets"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            self.active = false;
        }
    }
}

/// 解析提权 ETW helper 命令行参数：`--etw-helper <max_secs> <out_json_path> [stop_flag_path]`。
pub fn parse_etw_helper_args() -> Option<(u64, PathBuf, Option<PathBuf>)> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if (args.len() == 3 || args.len() == 4) && args[0] == "--etw-helper" {
        let secs = args[1].parse::<u64>().ok()?.clamp(5, 180);
        let out = PathBuf::from(&args[2]);
        let stop = args.get(3).map(PathBuf::from);
        return Some((secs, out, stop));
    }
    None
}

/// 提权 ETW helper 入口：抓拍完成后把 JSON 写入 `out_path` 并直接退出，不拉起 GUI。
#[cfg(windows)]
pub fn run_etw_helper(max_secs: u64, out_path: &Path, stop_flag: Option<&Path>) -> ! {
    let res = capture_xigncode_etw_local(max_secs, stop_flag);
    let ok = match serde_json::to_string(&res) {
        Ok(json) => {
            if let Some(parent) = out_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::write(out_path, json).is_ok()
        }
        Err(_) => false,
    };
    std::process::exit(if ok { 0 } else { 1 });
}

#[cfg(not(windows))]
pub fn run_etw_helper(_max_secs: u64, _out_path: &Path, _stop_flag: Option<&Path>) -> ! {
    std::process::exit(1);
}

/// 动态抓拍 Windows 内置 ETW 事件（进程/文件/注册表）。
///
/// 会等待 `xldr_Trove_GL_loader_x64.exe` / `xldr_trove_gl.exe` 出现并自动在其退出后结束，
/// 也支持通过 `stop_flag` 文件随时手动停止（最长 `max_secs` 秒兜底）。
/// 主程序无需管理员运行；未提权时会通过 UAC 单独拉起 `--etw-helper` 短命子进程。
#[cfg(windows)]
pub fn capture_xigncode_etw(max_secs: u64, stop_flag: Option<&Path>) -> EtwCaptureResult {
    let secs = max_secs.clamp(5, 180);
    if crate::native::is_elevated() {
        return capture_xigncode_etw_local(secs, stop_flag);
    }

    let captured_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let Ok(exe) = std::env::current_exe() else {
        return EtwCaptureResult {
            captured_at,
            duration_secs: 0,
            stop_reason: "未能启动".into(),
            conclusion: String::new(),
            total_events: 0,
            matched_events: 0,
            error: Some("无法定位当前程序路径以拉起提权抓拍 helper。".into()),
            lines: Vec::new(),
        };
    };

    let out_path = std::env::temp_dir().join(format!(
        "trovepal-etw-result-{}-{}.json",
        std::process::id(),
        chrono::Local::now().timestamp_millis()
    ));
    let _ = std::fs::remove_file(&out_path);
    let params = match stop_flag {
        Some(sf) => format!("--etw-helper {} \"{}\" \"{}\"", secs, out_path.display(), sf.display()),
        None => format!("--etw-helper {} \"{}\"", secs, out_path.display()),
    };

    match crate::native::runas_wait(&exe, &params) {
        Ok(_) => {
            let result = std::fs::read_to_string(&out_path)
                .ok()
                .and_then(|s| serde_json::from_str::<EtwCaptureResult>(&s).ok())
                .unwrap_or_else(|| EtwCaptureResult {
                    captured_at,
                    duration_secs: 0,
                    stop_reason: "helper 异常退出".into(),
                    conclusion: String::new(),
                    total_events: 0,
                    matched_events: 0,
                    error: Some("提权抓拍 helper 未返回有效结果。".into()),
                    lines: Vec::new(),
                });
            let _ = std::fs::remove_file(&out_path);
            result
        }
        Err(crate::native::RunAsError::Cancelled) => {
            let _ = std::fs::remove_file(&out_path);
            EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "已取消".into(),
                conclusion: String::new(),
                total_events: 0,
                matched_events: 0,
                error: Some("已取消管理员授权，未启动 ETW 抓拍。".into()),
                lines: Vec::new(),
            }
        }
        Err(crate::native::RunAsError::Failed(msg)) => {
            let _ = std::fs::remove_file(&out_path);
            EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
                total_events: 0,
                matched_events: 0,
                error: Some(format!("拉起提权抓拍 helper 失败：{msg}")),
                lines: Vec::new(),
            }
        }
    }
}

/// 在已提权进程内执行实际的 `logman` + `tracerpt` 动态 ETW 抓拍。
#[cfg(windows)]
fn capture_xigncode_etw_local(max_secs: u64, stop_flag: Option<&Path>) -> EtwCaptureResult {
    let captured_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let secs = max_secs.clamp(5, 180);

    if !crate::native::is_elevated() {
        return EtwCaptureResult {
            captured_at,
            duration_secs: 0,
            stop_reason: "权限不足".into(),
            conclusion: String::new(),
            total_events: 0,
            matched_events: 0,
            error: Some("需要管理员权限才能开启 ETW 会话，请以管理员身份运行本工具后重试。".into()),
            lines: Vec::new(),
        };
    }

    let session = format!("TrovePalXC_{}", std::process::id());
    let temp_dir = std::env::temp_dir().join(format!("trovepal-etw-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp_dir);
    let etl_path = temp_dir.join("trace.etl");
    let csv_path = temp_dir.join("trace.csv");
    let _ = std::fs::remove_file(&etl_path);
    let _ = std::fs::remove_file(&csv_path);

    // 清理可能残留的同名会话
    let _ = std::process::Command::new("logman")
        .args(["stop", &session, "-ets"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let start_out = std::process::Command::new("logman")
        .args([
            "start",
            &session,
            "-p",
            "Microsoft-Windows-Kernel-Process",
            "0x10",
            "4",
            "-ft",
            "1",
            "-o",
            &etl_path.to_string_lossy(),
            "-ets",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    match start_out {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let msg = decode_cmd_output(&out.stderr);
            let fallback = decode_cmd_output(&out.stdout);
            let detail = if !msg.trim().is_empty() { msg } else { fallback };
            let _ = std::fs::remove_dir_all(&temp_dir);
            return EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
                total_events: 0,
                matched_events: 0,
                error: Some(format!("启动 ETW 会话失败：{}", detail.trim())),
                lines: Vec::new(),
            };
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return EtwCaptureResult {
                captured_at,
                duration_secs: 0,
                stop_reason: "启动失败".into(),
                conclusion: String::new(),
                total_events: 0,
                matched_events: 0,
                error: Some(format!("调用 logman 失败：{e}")),
                lines: Vec::new(),
            };
        }
    }

    let mut guard = EtwSessionGuard {
        session: session.clone(),
        active: true,
    };

    // 仅采集轻量级的 Kernel-Process（启动/退出），避免全局 File/Registry 造成几十 MB ETL 让 tracerpt 卡死。

    // 动态等待：支持手动停止、检测到加载器/服务退出自动停止、游戏启动后自动停止，以及 max_secs 超时兜底。
    let started = std::time::Instant::now();
    let max_dur = std::time::Duration::from_secs(secs);
    let mut saw_loader = false;
    let mut loader_exit_at: Option<std::time::Instant> = None;
    let mut trove_seen_at: Option<std::time::Instant> = None;
    let mut stop_reason = format!("达到最长抓拍时长（{secs}s），自动停止");

    // 同步记录进程状态时间线，确保即使 ETW 解析异常也能直接看到完整启动链路。
    let mut timeline: Vec<String> = Vec::new();
    let mut saw_xldr_loader = false;
    let mut saw_xldr_svc = false;
    let mut saw_trove = false;
    let mut prev_xldr_loader = false;
    let mut prev_xldr_svc = false;
    let mut prev_trove = false;
    let mut prev_crash = false;

    loop {
        if let Some(sf) = stop_flag {
            if sf.exists() {
                stop_reason = "已手动停止抓拍".into();
                break;
            }
        }
        if started.elapsed() >= max_dur {
            break;
        }

        let cur_xldr_loader = crate::native::is_running(&["xldr_Trove_GL_loader_x64.exe"]);
        let cur_xldr_svc = crate::native::is_running(&["xldr_trove_gl.exe"]);
        let cur_trove = crate::native::is_running(&["Trove_x64.exe"]);
        let cur_crash = crate::native::is_running(&["CrashHandler.exe"]);

        if cur_xldr_loader { saw_xldr_loader = true; }
        if cur_xldr_svc { saw_xldr_svc = true; }
        if cur_trove { saw_trove = true; }

        let now_tag = chrono::Local::now().format("%H:%M:%S%.3f");
        if cur_xldr_loader != prev_xldr_loader {
            timeline.push(format!(
                "[{now_tag}] {} xldr_Trove_GL_loader_x64.exe",
                if cur_xldr_loader { "启动" } else { "退出" }
            ));
            prev_xldr_loader = cur_xldr_loader;
        }
        if cur_xldr_svc != prev_xldr_svc {
            timeline.push(format!(
                "[{now_tag}] {} xldr_trove_gl.exe（系统服务）",
                if cur_xldr_svc { "启动" } else { "退出" }
            ));
            prev_xldr_svc = cur_xldr_svc;
        }
        if cur_trove != prev_trove {
            timeline.push(format!(
                "[{now_tag}] {} Trove_x64.exe",
                if cur_trove { "启动" } else { "退出" }
            ));
            prev_trove = cur_trove;
        }
        if cur_crash != prev_crash {
            timeline.push(format!(
                "[{now_tag}] {} CrashHandler.exe",
                if cur_crash { "启动" } else { "退出" }
            ));
            prev_crash = cur_crash;
        }

        let loader_alive = cur_xldr_loader || cur_xldr_svc;
        let trove_alive = cur_trove;

        if loader_alive {
            saw_loader = true;
            loader_exit_at = None;
        }
        if trove_alive {
            let since = *trove_seen_at.get_or_insert_with(std::time::Instant::now);
            if saw_loader && since.elapsed() >= std::time::Duration::from_secs(2) {
                stop_reason = "检测到 Trove_x64.exe 已成功启动，自动停止".into();
                break;
            }
        } else {
            trove_seen_at = None;
        }

        if saw_loader && !loader_alive && !trove_alive {
            let since = *loader_exit_at.get_or_insert_with(std::time::Instant::now);
            if since.elapsed() >= std::time::Duration::from_millis(1200) {
                stop_reason = "检测到加载器/反作弊服务已退出，自动停止".into();
                break;
            }
        }

        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    let elapsed_secs = started.elapsed().as_secs();
    let recent_codes = query_xldr_7023_errors(elapsed_secs + 5);
    let conclusion = build_capture_conclusion(saw_xldr_loader, saw_xldr_svc, saw_trove, &recent_codes);

    // 显式停止后再用 tracerpt 转 CSV（确保文件 flush 完成）
    let _ = std::process::Command::new("logman")
        .args(["stop", &session, "-ets"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    guard.active = false;

    let tr_child = std::process::Command::new("tracerpt")
        .args([
            &etl_path.to_string_lossy(),
            "-o",
            &csv_path.to_string_lossy(),
            "-of",
            "CSV",
            "-y",
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();

    let result = match tr_child {
        Ok(mut child) => {
            let wait_start = std::time::Instant::now();
            let timeout = std::time::Duration::from_secs(20);
            let mut timed_out = false;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        if status.success() && csv_path.is_file() {
                            break;
                        }
                        timed_out = false;
                        break;
                    }
                    Ok(None) => {
                        if wait_start.elapsed() >= timeout {
                            let _ = child.kill();
                            let _ = child.wait();
                            timed_out = true;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    Err(_) => break,
                }
            }
            if timed_out {
                EtwCaptureResult {
                    captured_at,
                    duration_secs: elapsed_secs,
                    stop_reason,
                    conclusion,
                    total_events: 0,
                    matched_events: timeline.len(),
                    error: Some("解析 ETL 超时（>20s），已自动终止 tracerpt。".into()),
                    lines: timeline,
                }
            } else if csv_path.is_file() {
                let bytes = std::fs::read(&csv_path).unwrap_or_default();
                let text = decode_cmd_output(&bytes);
                let (total, matched, etw_lines) = filter_etw_csv_lines(&text, 40);
                let mut combined = timeline.clone();
                if !etw_lines.is_empty() {
                    if !combined.is_empty() {
                        combined.push("--- ETW 明细 ---".into());
                    }
                    combined.extend(etw_lines);
                }
                let final_matched = matched.max(timeline.len());
                EtwCaptureResult {
                    captured_at,
                    duration_secs: elapsed_secs,
                    stop_reason,
                    conclusion,
                    total_events: total,
                    matched_events: final_matched,
                    error: None,
                    lines: combined,
                }
            } else {
                EtwCaptureResult {
                    captured_at,
                    duration_secs: elapsed_secs,
                    stop_reason,
                    conclusion,
                    total_events: 0,
                    matched_events: timeline.len(),
                    error: Some("解析 ETL 失败（未生成 CSV）。".into()),
                    lines: timeline,
                }
            }
        }
        Err(e) => EtwCaptureResult {
            captured_at,
            duration_secs: elapsed_secs,
            stop_reason,
            conclusion,
            total_events: 0,
            matched_events: timeline.len(),
            error: Some(format!("调用 tracerpt 失败：{e}")),
            lines: timeline,
        },
    };

    let _ = std::fs::remove_dir_all(&temp_dir);
    result
}

#[cfg(not(windows))]
pub fn capture_xigncode_etw(max_secs: u64, _stop_flag: Option<&Path>) -> EtwCaptureResult {
    EtwCaptureResult {
        captured_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        duration_secs: max_secs,
        stop_reason: "不支持的平台".into(),
        conclusion: String::new(),
        total_events: 0,
        matched_events: 0,
        error: Some("ETW 抓拍仅支持 Windows。".into()),
        lines: Vec::new(),
    }
}

/// 「验证结论」结果：安全验证 Trove_x64.exe 本体能否直接启动，并动态对照系统/应用日志错误码。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyConclusionResult {
    pub checked_at: String,
    pub trove_can_start: bool,
    pub trove_exit_info: String,
    pub xldr_svc_exists: bool,
    pub service_errors: Vec<String>,
    pub app_crashes: Vec<String>,
    pub summary: String,
}

impl VerifyConclusionResult {
    pub fn to_report_text(&self) -> String {
        let svc_text = if self.service_errors.is_empty() {
            "无".to_string()
        } else {
            format_code_counts(&self.service_errors)
        };
        let app_text = if self.app_crashes.is_empty() {
            "无".to_string()
        } else {
            self.app_crashes.iter().take(3).cloned().collect::<Vec<_>>().join("；")
        };
        format!(
            "=== TrovePal 结论验证 ({}) ===\nTrove_x64.exe 直接启动: {}\nxldr_trove_gl.exe 存在: {}\n近 24h 服务 7023 报错: {}\n近 24h 应用崩溃 1000: {}\n验证结论: {}\n",
            self.checked_at,
            self.trove_exit_info,
            if self.xldr_svc_exists { "是" } else { "否" },
            svc_text,
            app_text,
            self.summary
        )
    }
}

/// 验证结论：尝试直接启动 `Trove_x64.exe`（最多观察 5 秒后自动结束测试进程），
/// 结合 `xldr_trove_gl.exe` 与近 24h 动态提取的 System/Application 错误码给出客观验证结果。
#[cfg(windows)]
pub fn verify_conclusion(game_dir: &str) -> VerifyConclusionResult {
    let checked_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let trove_exe = Path::new(game_dir).join("Trove_x64.exe");
    let xldr_svc_exists =
        Path::new(r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe").is_file();
    let service_errors = query_xldr_7023_errors(86_400);
    let app_crashes = query_app_crash_events(86_400);

    if !trove_exe.is_file() {
        return VerifyConclusionResult {
            checked_at,
            trove_can_start: false,
            trove_exit_info: "文件不存在".into(),
            xldr_svc_exists,
            service_errors,
            app_crashes,
            summary: format!("未找到 {}，请先在 Steam/Glyph 校验游戏文件完整性。", trove_exe.display()),
        };
    }

    let (trove_can_start, trove_exit_info) = match std::process::Command::new(&trove_exe)
        .current_dir(game_dir)
        .spawn()
    {
        Ok(mut child) => {
            let start = std::time::Instant::now();
            let wait_for = std::time::Duration::from_secs(5);
            let mut exited_info: Option<String> = None;
            loop {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let code = status.code().unwrap_or(-1);
                        exited_info = Some(format!(
                            "5 秒内退出（退出码 {code} / 0x{:08X}）",
                            code as u32
                        ));
                        break;
                    }
                    Ok(None) => {
                        if start.elapsed() >= wait_for {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                    Err(e) => {
                        exited_info = Some(format!("等待状态失败：{e}"));
                        break;
                    }
                }
            }
            match exited_info {
                Some(info) => (false, info),
                None => (true, "成功存活超过 5 秒（已自动关闭测试进程）".into()),
            }
        }
        Err(e) => (false, format!("启动失败：{e}")),
    };

    let summary = if trove_can_start && !service_errors.is_empty() {
        format!(
            "结论成立：Trove_x64.exe 本体可正常启动，而近 24 小时系统日志出现 {} 次 xldr_trove_gl 服务报错（{}）。问题出在反作弊服务未能拉起游戏，建议将本报告提交给 Gamigo / Trove 客服排查。",
            service_errors.len(),
            format_code_counts(&service_errors)
        )
    } else if trove_can_start {
        "Trove_x64.exe 本体可正常启动，近 24 小时未见 xldr_trove_gl 服务 7023 报错。若仍无法从 Glyph 进入，建议在 Steam/Glyph 校验完整性后重试。".into()
    } else if !app_crashes.is_empty() {
        format!(
            "直接启动 Trove_x64.exe 失败（{trove_exit_info}），且捕获到应用崩溃：{}。",
            app_crashes[0]
        )
    } else {
        format!(
            "直接启动 Trove_x64.exe 失败（{trove_exit_info}），问题可能涉及游戏本体、运行库或权限，建议校验游戏完整性并检查 Windows 应用程序崩溃日志。"
        )
    };

    VerifyConclusionResult {
        checked_at,
        trove_can_start,
        trove_exit_info,
        xldr_svc_exists,
        service_errors,
        app_crashes,
        summary,
    }
}

#[cfg(not(windows))]
pub fn verify_conclusion(_game_dir: &str) -> VerifyConclusionResult {
    VerifyConclusionResult {
        checked_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        trove_can_start: false,
        trove_exit_info: "不支持的平台".into(),
        xldr_svc_exists: false,
        service_errors: Vec::new(),
        app_crashes: Vec::new(),
        summary: "验证功能仅支持 Windows。".into(),
    }
}

fn build_capture_conclusion(
    saw_xldr_loader: bool,
    saw_xldr_svc: bool,
    saw_trove: bool,
    service_errors: &[String],
) -> String {
    if saw_trove {
        return "启动链路正常：已检测到 Trove_x64.exe 成功启动。".into();
    }
    if saw_xldr_svc && !service_errors.is_empty() {
        return format!(
            "C:\\Program Files\\Common Files\\Wellbia.com\\xldr_trove_gl.exe 服务异常停止（{}），退出后无法拉起游戏 Trove_x64.exe 程序，请验证该问题。",
            format_code_counts(service_errors)
        );
    }
    if saw_xldr_svc {
        return r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe 退出后无法拉起游戏 Trove_x64.exe 程序，请验证该问题。".into();
    }
    if saw_xldr_loader {
        return "xldr_Trove_GL_loader_x64.exe 退出后未能拉起游戏 Trove_x64.exe 程序，请验证反作弊加载器与系统日志。".into();
    }
    "抓拍期间未检测到加载器或游戏进程启动，请确认允许管理员授权后已在 Glyph 点击「游玩」。".into()
}

/// 从 `tracerpt` 输出的 CSV 文本中解析表头并筛选与反作弊/游戏相关的行，
/// 格式化为人类可读摘要，返回 `(总行数, 命中数, 最后 max_lines 条)`。
fn filter_etw_csv_lines(csv: &str, max_lines: usize) -> (usize, usize, Vec<String>) {
    let mut total = 0usize;
    let mut matches = Vec::new();
    let mut col_idx = EtwColumns::default();
    let mut header_parsed = false;

    for line in csv.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !header_parsed {
            let fields = parse_csv_fields(trimmed);
            if fields
                .first()
                .map(|s| s.eq_ignore_ascii_case("Event Name"))
                .unwrap_or(false)
            {
                col_idx = EtwColumns::from_header(&fields);
                header_parsed = true;
                continue;
            }
            header_parsed = true;
        }

        total += 1;
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("xldr_trove_gl")
            || lower.contains("xldr_trove")
            || lower.contains("trove_x64")
            || lower.contains("xhunter")
            || lower.contains("wellbia")
            || lower.contains("xigncode")
        {
            let fields = parse_csv_fields(trimmed);
            matches.push(format_etw_row(&fields, &col_idx));
        }
    }
    let matched = matches.len();
    let start = matched.saturating_sub(max_lines);
    (total, matched, matches[start..].to_vec())
}

#[derive(Debug, Default)]
struct EtwColumns {
    event_name: Option<usize>,
    event_type: Option<usize>,
    event_id: Option<usize>,
    pid: Option<usize>,
    user_data_start: Option<usize>,
}

impl EtwColumns {
    fn from_header(headers: &[String]) -> Self {
        let mut c = Self::default();
        for (i, h) in headers.iter().enumerate() {
            match h.trim().to_ascii_lowercase().as_str() {
                "event name" => c.event_name = Some(i),
                "type" => c.event_type = Some(i),
                "event id" => c.event_id = Some(i),
                "process id" | "pid" => c.pid = Some(i),
                "user data" => c.user_data_start = Some(i),
                _ => {}
            }
        }
        c
    }
}

fn format_etw_row(fields: &[String], cols: &EtwColumns) -> String {
    let ev_name = cols
        .event_name
        .and_then(|i| fields.get(i))
        .map(String::as_str)
        .unwrap_or("");
    let ev_type = cols
        .event_type
        .and_then(|i| fields.get(i))
        .map(String::as_str)
        .unwrap_or("");
    let ev_id = cols
        .event_id
        .and_then(|i| fields.get(i))
        .map(String::as_str)
        .unwrap_or("");

    let label = match (ev_name.to_ascii_lowercase().as_str(), ev_id.trim()) {
        (n, "1") if n.contains("kernel-process") => "进程启动".to_string(),
        (n, "2") if n.contains("kernel-process") => "进程退出".to_string(),
        (n, _) if n.contains("kernel-process") => format!("进程({ev_id})"),
        (n, _) if n.contains("kernel-file") => {
            if !ev_type.is_empty() && ev_type != "win:Info" {
                format!("文件/{ev_type}")
            } else {
                format!("文件({ev_id})")
            }
        }
        (n, _) if n.contains("kernel-registry") => {
            if !ev_type.is_empty() && ev_type != "win:Info" {
                format!("注册表/{ev_type}")
            } else {
                format!("注册表({ev_id})")
            }
        }
        _ => {
            if !ev_name.is_empty() {
                ev_name.to_string()
            } else {
                "事件".to_string()
            }
        }
    };

    let pid_part = cols
        .pid
        .and_then(|i| fields.get(i))
        .map(|raw| {
            let s = raw.trim();
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u32::from_str_radix(hex, 16)
                    .map(|v| format!("PID={v}"))
                    .unwrap_or_else(|_| format!("PID={s}"))
            } else if !s.is_empty() {
                format!("PID={s}")
            } else {
                String::new()
            }
        })
        .unwrap_or_default();

    let payload_start = cols.user_data_start.unwrap_or_else(|| fields.len().saturating_sub(1));
    let payload: Vec<&str> = fields
        .iter()
        .skip(payload_start)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.starts_with("{00000000-"))
        .collect();
    let data = payload.join(" | ");
    let data_capped: String = data.chars().take(480).collect();

    let mut parts = vec![format!("[{label}]")];
    if !pid_part.is_empty() {
        parts.push(pid_part);
    }
    if !data_capped.is_empty() {
        parts.push(data_capped);
    }
    parts.join(" ")
}

fn parse_csv_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes => {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            }
            '"' => in_quotes = true,
            ',' if !in_quotes => {
                fields.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    fields.push(cur.trim().to_string());
    fields
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_etw_csv_lines_for_xigncode_and_trove() {
        let csv = "\
Event Name, Type, Event ID, Process ID, User Data
Microsoft-Windows-Kernel-File, Create, 12, 0x00001000, C:\\Windows\\System32\\notepad.exe
Microsoft-Windows-Kernel-File, Create, 12, 0x00000010, C:\\Program Files\\Common Files\\Wellbia.com\\xldr_trove_gl.exe
Microsoft-Windows-Kernel-Registry, OpenKey, 1, 0x00000020, HKLM\\SYSTEM\\CurrentControlSet\\Services\\xhunter1
Microsoft-Windows-Kernel-Process, win:Start, 1, 0x00000100, D:\\Game\\Trove_x64.exe
";
        let (total, matched, lines) = filter_etw_csv_lines(csv, 2);
        assert_eq!(total, 4);
        assert_eq!(matched, 3);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("[注册表/OpenKey] PID=32"));
        assert!(lines[0].contains("xhunter1"));
        assert!(lines[1].contains("[进程启动] PID=256"));
        assert!(lines[1].contains("Trove_x64.exe"));
    }

    #[test]
    fn parses_dynamic_7023_error_codes() {
        let sample = "\
Event[0]:
  Event ID: 7023
  Description: XIGNCODE3 for Trove_GL 服务因下列错误而停止: %%3759738912
Event[1]:
  Event ID: 7023
  Description: Some other service failed: %%1234
Event[2]:
  Event ID: 7023
  Description: xldr_trove_gl stopped with 0xE0191020
Event[3]:
  Event ID: 7023
  Description: xldr_trove_gl stopped with %%1053
";
        let codes = extract_xldr_7023_codes(sample);
        assert_eq!(codes.len(), 3);
        assert_eq!(codes[0], "0xE0191020 (3759738912)");
        assert_eq!(codes[1], "0xE0191020 (3759738912)");
        assert_eq!(codes[2], "0x0000041D (1053)");
        assert_eq!(
            format_code_counts(&codes),
            "0xE0191020 (3759738912) ×2、0x0000041D (1053)"
        );
    }

    #[test]
    fn parses_app_1000_crash_events() {
        let sample = "\
Event[0]:
  Event ID: 1000
  Description: 错误应用程序名称: Trove_x64.exe，版本: 0.0.0.0
错误模块名称: ntdll.dll, 版本: 10.0.26100.1
异常代码: 0xc000007b
Event[1]:
  Event ID: 1000
  Description: Faulting application name: notepad.exe, version: 1.0
Faulting module name: foo.dll, version: 1.0
Exception code: 0xc0000005
";
        let crashes = extract_app_1000_crashes(sample);
        assert_eq!(crashes.len(), 1);
        assert!(crashes[0].contains("Trove_x64.exe"));
        assert!(crashes[0].contains("ntdll.dll"));
        assert!(crashes[0].contains("0xc000007b"));
    }

    #[test]
    fn matches_known_conflict_drivers_case_insensitive() {
        let sc = "\
SERVICE_NAME: ace-boot
        TYPE               : 1  KERNEL_DRIVER
SERVICE_NAME: RTCore64
        TYPE               : 1  KERNEL_DRIVER
SERVICE_NAME: SomeBenignDriver
        TYPE               : 1  KERNEL_DRIVER
";
        let found = match_conflict_drivers(sc);
        assert_eq!(found.len(), 2);
        assert!(found[0].starts_with("ACE-BOOT"));
        assert!(found[1].starts_with("RTCore64"));
    }

    #[test]
    fn formats_report_text() {
        let r = LaunchDiagReport {
            generated_at: "2026-12-27 17:50:00".into(),
            game_dir: r"D:\Game\Trove\Live".into(),
            glyph_root: Some(r"D:\Game\Trove".into()),
            items: vec![LaunchCheckItem {
                id: "xigncode_event".into(),
                title: "系统日志 0xE0191020 检测".into(),
                status: LaunchCheckStatus::Fail,
                detail: "捕获 3 次".into(),
                hint: Some("排查冲突驱动".into()),
            }],
        };
        assert!(r.has_fail());
        let txt = r.to_report_text();
        assert!(txt.contains("[FAIL] 系统日志 0xE0191020 检测：捕获 3 次"));
        assert!(txt.contains("建议：排查冲突驱动"));
    }
}
