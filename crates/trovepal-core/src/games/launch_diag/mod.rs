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
    pub conflict_drivers: Vec<ConflictDriverInfo>,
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
        out.push_str(&crate::i18n::tf(
            "launch.diag.report.header",
            std::slice::from_ref(&self.generated_at),
        ));
        out.push_str(&format!("game_dir: {}\n", self.game_dir));
        let not_found = crate::i18n::t("launch.diag.report.notFound");
        out.push_str(&format!(
            "glyph_root: {}\n\n",
            self.glyph_root.as_deref().unwrap_or(&not_found)
        ));
        for item in &self.items {
            out.push_str(&format!(
                "[{}] {}：{}\n",
                item.status.tag(),
                item.title,
                item.detail
            ));
            if let Some(hint) = item.hint.as_deref().filter(|s| !s.is_empty()) {
                out.push_str(&crate::i18n::tf(
                    "launch.diag.report.suggestion",
                    &[hint.to_string()],
                ));
            }
        }
        out
    }
}

/// 白名单高嫌疑冲突内核驱动定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConflictDriverSpec {
    pub name: &'static str,
    pub label_key: &'static str,
    pub side_effect_key: &'static str,
}

impl ConflictDriverSpec {
    pub fn label(&self) -> String {
        crate::i18n::t(self.label_key)
    }

    pub fn side_effect(&self) -> String {
        crate::i18n::t(self.side_effect_key)
    }
}

/// 运行中的高嫌疑冲突驱动详情（供 UI 展示停用/恢复操作）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictDriverInfo {
    pub name: String,
    pub label: String,
    pub side_effect: String,
    pub running: bool,
    pub start_type: Option<u32>,
    pub backup_start: Option<u32>,
}

/// 高嫌疑冲突内核驱动列表（名称大小写不敏感；也是停用/恢复 helper 的严格白名单）。
pub const CONFLICT_DRIVERS: &[ConflictDriverSpec] = &[
    ConflictDriverSpec {
        name: "ACE-BOOT",
        label_key: "launch.diag.driver.spec.ace_boot.label",
        side_effect_key: "launch.diag.driver.spec.ace_boot.sideEffect",
    },
    ConflictDriverSpec {
        name: "RTCore64",
        label_key: "launch.diag.driver.spec.rtcore64.label",
        side_effect_key: "launch.diag.driver.spec.rtcore64.sideEffect",
    },
    ConflictDriverSpec {
        name: "MessageTransfer",
        label_key: "launch.diag.driver.spec.messagetransfer.label",
        side_effect_key: "launch.diag.driver.spec.messagetransfer.sideEffect",
    },
    ConflictDriverSpec {
        name: "wxrjsqxyz",
        label_key: "launch.diag.driver.spec.wxrjsqxyz.label",
        side_effect_key: "launch.diag.driver.spec.wxrjsqxyz.sideEffect",
    },
    ConflictDriverSpec {
        name: "kodriversys",
        label_key: "launch.diag.driver.spec.kodriversys.label",
        side_effect_key: "launch.diag.driver.spec.kodriversys.sideEffect",
    },
    ConflictDriverSpec {
        name: "mxnetfilter",
        label_key: "launch.diag.driver.spec.mxnetfilter.label",
        side_effect_key: "launch.diag.driver.spec.mxnetfilter.sideEffect",
    },
    ConflictDriverSpec {
        name: "nftchopix",
        label_key: "launch.diag.driver.spec.nftchopix.label",
        side_effect_key: "launch.diag.driver.spec.nftchopix.sideEffect",
    },
    ConflictDriverSpec {
        name: "tmnetfilter",
        label_key: "launch.diag.driver.spec.tmnetfilter.label",
        side_effect_key: "launch.diag.driver.spec.tmnetfilter.sideEffect",
    },
    ConflictDriverSpec {
        name: "Ld9BoxSup",
        label_key: "launch.diag.driver.spec.ld9boxsup.label",
        side_effect_key: "launch.diag.driver.spec.ld9boxsup.sideEffect",
    },
    ConflictDriverSpec {
        name: "RvNetMP60",
        label_key: "launch.diag.driver.spec.rvnetmp60.label",
        side_effect_key: "launch.diag.driver.spec.rvnetmp60.sideEffect",
    },
];

/// 执行一次只读的启动与反作弊自检。
pub fn run(game_dir: &str) -> LaunchDiagReport {
    let generated_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let glyph_root = resolve_glyph_root(game_dir);
    let mut items = Vec::new();

    items.push(check_executables(game_dir, glyph_root.as_deref()));
    #[cfg(windows)]
    let conflict_drivers = {
        items.push(check_runasadmin());
        items.push(check_xldr_service());
        items.push(check_xigncode_event_errors());
        items.push(check_app_crash_events());
        let (driver_item, found_drivers) = check_conflict_drivers();
        items.push(driver_item);
        items.push(check_hvci());
        found_drivers
    };
    #[cfg(not(windows))]
    let conflict_drivers = Vec::new();
    items.push(check_glyph_cfg(glyph_root.as_deref()));
    items.push(check_xigncode_log(game_dir));
    items.push(check_glyph_log(glyph_root.as_deref()));

    LaunchDiagReport {
        generated_at,
        game_dir: game_dir.to_string(),
        glyph_root: glyph_root.map(|p| p.to_string_lossy().to_string()),
        items,
        conflict_drivers,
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
            parts.push(crate::i18n::tf(
                "launch.diag.exes.smallLoaderTag",
                &[fmt_size(&xldr_exe)],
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
            title: crate::i18n::t("launch.diag.exes.title"),
            status: LaunchCheckStatus::Fail,
            detail: crate::i18n::tf(
                "launch.diag.exes.missing",
                &[missing.join(&crate::i18n::t("launch.diag.listSep"))],
            ),
            hint: Some(crate::i18n::t("launch.diag.exes.missingHint")),
        };
    }

    let status = if custom_loader {
        LaunchCheckStatus::Info
    } else {
        LaunchCheckStatus::Ok
    };
    let hint = custom_loader.then(|| crate::i18n::t("launch.diag.exes.customLoaderHint"));
    LaunchCheckItem {
        id: "exes".into(),
        title: crate::i18n::t("launch.diag.exes.title"),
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
            title: crate::i18n::t("launch.diag.runasadmin.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::tf(
                "launch.diag.runasadmin.troveAdmin",
                &[trove_admin.join(", ")],
            ),
            hint: Some(crate::i18n::t("launch.diag.runasadmin.troveAdminHint")),
        };
    }

    if glyph_admin.is_empty() {
        return LaunchCheckItem {
            id: "runasadmin".into(),
            title: crate::i18n::t("launch.diag.runasadmin.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::t("launch.diag.runasadmin.glyphMissing"),
            hint: Some(crate::i18n::t("launch.diag.runasadmin.glyphMissingHint")),
        };
    }

    LaunchCheckItem {
        id: "runasadmin".into(),
        title: crate::i18n::t("launch.diag.runasadmin.title"),
        status: LaunchCheckStatus::Ok,
        detail: crate::i18n::t("launch.diag.runasadmin.ok"),
        hint: None,
    }
}

#[cfg(windows)]
fn check_xldr_service() -> LaunchCheckItem {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let svc_exe = Path::new(r"C:\Program Files\Common Files\Wellbia.com\xldr_trove_gl.exe");
    let exe_info = if svc_exe.is_file() {
        crate::i18n::tf("launch.diag.xldr.exeExists", &[fmt_size(svc_exe)])
    } else {
        crate::i18n::t("launch.diag.xldr.exeMissing")
    };

    let reg = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Services\xldr_trove_gl");
    let (status, detail, hint) = match reg {
        Ok(k) => {
            let start: u32 = k.get_value("Start").unwrap_or(99);
            let start_label = drivers::start_type_label(start);
            if start == 4 {
                (
                    LaunchCheckStatus::Warn,
                    crate::i18n::tf("launch.diag.xldr.disabled", &[exe_info]),
                    Some(crate::i18n::t("launch.diag.xldr.disabledHint")),
                )
            } else if !svc_exe.is_file() {
                (
                    LaunchCheckStatus::Warn,
                    crate::i18n::tf("launch.diag.xldr.registeredMissingExe", &[start_label]),
                    Some(crate::i18n::t("launch.diag.xldr.registeredMissingExeHint")),
                )
            } else {
                (
                    LaunchCheckStatus::Ok,
                    crate::i18n::tf("launch.diag.xldr.registeredOk", &[start_label, exe_info]),
                    None,
                )
            }
        }
        Err(_) => (
            LaunchCheckStatus::Info,
            crate::i18n::tf("launch.diag.xldr.notRegistered", &[exe_info]),
            Some(crate::i18n::t("launch.diag.xldr.notRegisteredHint")),
        ),
    };

    LaunchCheckItem {
        id: "xldr_service".into(),
        title: crate::i18n::t("launch.diag.xldr.title"),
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
            title: crate::i18n::t("launch.diag.event7023.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::t("launch.diag.event7023.readFailed"),
            hint: None,
        };
    };
    if !errors.is_empty() {
        let code_summary = format_code_counts(&errors);
        return LaunchCheckItem {
            id: "xigncode_event".into(),
            title: crate::i18n::t("launch.diag.event7023.title"),
            status: LaunchCheckStatus::Fail,
            detail: crate::i18n::tf(
                "launch.diag.event7023.found",
                &[errors.len().to_string(), code_summary],
            ),
            hint: Some(crate::i18n::t("launch.diag.event7023.foundHint")),
        };
    }

    LaunchCheckItem {
        id: "xigncode_event".into(),
        title: crate::i18n::t("launch.diag.event7023.title"),
        status: LaunchCheckStatus::Ok,
        detail: crate::i18n::t("launch.diag.event7023.ok"),
        hint: None,
    }
}

#[cfg(windows)]
fn check_app_crash_events() -> LaunchCheckItem {
    let Some(crashes) = query_app_crash_events(86_400) else {
        return LaunchCheckItem {
            id: "app_crash".into(),
            title: crate::i18n::t("launch.diag.appCrash.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::t("launch.diag.appCrash.readFailed"),
            hint: None,
        };
    };
    if crashes.is_empty() {
        return LaunchCheckItem {
            id: "app_crash".into(),
            title: crate::i18n::t("launch.diag.appCrash.title"),
            status: LaunchCheckStatus::Ok,
            detail: crate::i18n::t("launch.diag.appCrash.ok"),
            hint: None,
        };
    }
    let preview = crashes
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(&crate::i18n::t("launch.diag.semiSep"));
    LaunchCheckItem {
        id: "app_crash".into(),
        title: crate::i18n::t("launch.diag.appCrash.title"),
        status: LaunchCheckStatus::Fail,
        detail: crate::i18n::tf(
            "launch.diag.appCrash.found",
            &[crashes.len().to_string(), preview],
        ),
        hint: Some(crate::i18n::t("launch.diag.appCrash.foundHint")),
    }
}

#[cfg(windows)]
fn query_xldr_7023_errors(window_secs: u64) -> Option<Vec<String>> {
    let ms = window_secs.saturating_mul(1000).max(10_000);
    let query = format!(
        "*[System[Provider[@Name='Service Control Manager'] and EventID=7023 and TimeCreated[timediff(@SystemTime) <= {ms}]]]"
    );
    let Ok(out) = std::process::Command::new("wevtutil")
        .args(["qe", "System", &format!("/q:{query}"), "/f:xml", "/rd:true", "/c:25"])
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
///
/// 优先支持 `/f:xml`（免疫多语言模板与编码差异），同时兼容 `/f:text` 输出。
fn extract_xldr_7023_codes(text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    if text.contains("<Event") {
        for block in text.split("<Event").skip(1) {
            let lower = block.to_ascii_lowercase();
            if !lower.contains("xigncode3 for trove_gl") && !lower.contains("xldr_trove_gl") {
                continue;
            }
            let code = extract_xml_data_value(block, "param2")
                .and_then(|v| extract_error_code(v))
                .or_else(|| extract_error_code(block));
            codes.push(code.unwrap_or_else(|| crate::i18n::t("launch.diag.unknownErrorCode")));
        }
        return codes;
    }

    for block in text.split("Event[") {
        let lower = block.to_ascii_lowercase();
        if !lower.contains("xigncode3 for trove_gl") && !lower.contains("xldr_trove_gl") {
            continue;
        }
        if let Some(code) = extract_error_code(block) {
            codes.push(code);
        } else {
            codes.push(crate::i18n::t("launch.diag.unknownErrorCode"));
        }
    }
    codes
}

fn extract_xml_data_value<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['\'', '"'] {
        let marker = format!("Name={quote}{name}{quote}>");
        if let Some(idx) = block.find(&marker) {
            let rest = &block[idx + marker.len()..];
            if let Some(end) = rest.find("</Data>") {
                let val = rest[..end].trim();
                if !val.is_empty() {
                    return Some(val);
                }
            }
        }
    }
    None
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
        .map(|(k, n)| {
            if n > 1 {
                crate::i18n::tf("launch.diag.codeCount", &[k, n.to_string()])
            } else {
                k
            }
        })
        .collect::<Vec<_>>()
        .join(&crate::i18n::t("launch.diag.listSep"))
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
            .unwrap_or_else(|| crate::i18n::t("launch.diag.unknownApp"));
        let module = extract_kv_value(block, &["错误模块名称:", "Faulting module name:"]);
        let code = extract_kv_value(block, &["异常代码:", "Exception code:"]);
        let mut parts = vec![app];
        if let Some(m) = module {
            parts.push(crate::i18n::tf("launch.diag.module", &[m]));
        }
        if let Some(c) = code {
            parts.push(crate::i18n::tf("launch.diag.exceptionCode", &[c]));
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
fn check_conflict_drivers() -> (LaunchCheckItem, Vec<ConflictDriverInfo>) {
    #[cfg(debug_assertions)]
    if drivers::sim_drivers_enabled() {
        let dir = drivers::backup_dir();
        let state = drivers::load_or_init_sim_state(&dir);
        let backups = drivers::list_backed_up_drivers();
        let mut matched = Vec::new();
        let mut labels = Vec::new();
        for spec in CONFLICT_DRIVERS {
            let Some(sim) = state
                .entries
                .iter()
                .find(|e| e.running && e.name.eq_ignore_ascii_case(spec.name))
            else {
                continue;
            };
            let backup_start = backups
                .iter()
                .find(|b| b.name.eq_ignore_ascii_case(spec.name))
                .map(|b| b.original_start);
            let label = spec.label();
            let side_effect = spec.side_effect();
            labels.push(crate::i18n::tf(
                "launch.diag.driver.nameLabel",
                &[spec.name.to_string(), label.clone()],
            ));
            matched.push(ConflictDriverInfo {
                name: spec.name.to_string(),
                label,
                side_effect,
                running: true,
                start_type: Some(sim.start),
                backup_start,
            });
        }
        if matched.is_empty() {
            return (
                LaunchCheckItem {
                    id: "conflict_drivers".into(),
                    title: crate::i18n::t("launch.diag.conflict.title"),
                    status: LaunchCheckStatus::Ok,
                    detail: crate::i18n::t("launch.diag.conflict.simOk"),
                    hint: None,
                },
                matched,
            );
        }
        return (
            LaunchCheckItem {
                id: "conflict_drivers".into(),
                title: crate::i18n::t("launch.diag.conflict.title"),
                status: LaunchCheckStatus::Warn,
                detail: crate::i18n::tf(
                    "launch.diag.conflict.simFound",
                    &[
                        matched.len().to_string(),
                        labels.join(&crate::i18n::t("launch.diag.listSep")),
                    ],
                ),
                hint: Some(crate::i18n::t("launch.diag.conflict.simHint")),
            },
            matched,
        );
    }

    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;

    let output = std::process::Command::new("sc")
        .args(["query", "type=", "driver"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let Ok(out) = output else {
        return (
            LaunchCheckItem {
                id: "conflict_drivers".into(),
                title: crate::i18n::t("launch.diag.conflict.title"),
                status: LaunchCheckStatus::Warn,
                detail: crate::i18n::t("launch.diag.conflict.scFailed"),
                hint: None,
            },
            Vec::new(),
        );
    };

    if !out.status.success() {
        return (
            LaunchCheckItem {
                id: "conflict_drivers".into(),
                title: crate::i18n::t("launch.diag.conflict.title"),
                status: LaunchCheckStatus::Warn,
                detail: crate::i18n::tf(
                    "launch.diag.conflict.scExitCode",
                    &[out.status.code().unwrap_or(-1).to_string()],
                ),
                hint: None,
            },
            Vec::new(),
        );
    }

    let text = decode_cmd_output(&out.stdout);
    let active = parse_active_service_names(&text);
    let backups = drivers::list_backed_up_drivers();
    let mut matched = Vec::new();
    let mut labels = Vec::new();

    for spec in CONFLICT_DRIVERS {
        if !active.iter().any(|a| a.eq_ignore_ascii_case(spec.name)) {
            continue;
        }
        let subkey = format!(r"SYSTEM\CurrentControlSet\Services\{}", spec.name);
        let start_type = RegKey::predef(HKEY_LOCAL_MACHINE)
            .open_subkey(&subkey)
            .ok()
            .and_then(|k| k.get_value::<u32, _>("Start").ok());
        let backup_start = backups
            .iter()
            .find(|b| b.name.eq_ignore_ascii_case(spec.name))
            .map(|b| b.original_start);

        let label = spec.label();
        let side_effect = spec.side_effect();
        labels.push(crate::i18n::tf(
            "launch.diag.driver.nameLabel",
            &[spec.name.to_string(), label.clone()],
        ));
        matched.push(ConflictDriverInfo {
            name: spec.name.to_string(),
            label,
            side_effect,
            running: true,
            start_type,
            backup_start,
        });
    }

    if matched.is_empty() {
        return (
            LaunchCheckItem {
                id: "conflict_drivers".into(),
                title: crate::i18n::t("launch.diag.conflict.title"),
                status: LaunchCheckStatus::Ok,
                detail: crate::i18n::t("launch.diag.conflict.ok"),
                hint: None,
            },
            matched,
        );
    }

    (
        LaunchCheckItem {
            id: "conflict_drivers".into(),
            title: crate::i18n::t("launch.diag.conflict.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::tf(
                "launch.diag.conflict.found",
                &[
                    matched.len().to_string(),
                    labels.join(&crate::i18n::t("launch.diag.listSep")),
                ],
            ),
            hint: Some(crate::i18n::t("launch.diag.conflict.foundHint")),
        },
        matched,
    )
}

fn parse_active_service_names(sc_output: &str) -> Vec<String> {
    sc_output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            trimmed
                .strip_prefix("SERVICE_NAME:")
                .map(|s| s.trim().to_ascii_lowercase())
        })
        .collect()
}

#[cfg(test)]
fn match_conflict_drivers(sc_output: &str) -> Vec<String> {
    let active = parse_active_service_names(sc_output);
    CONFLICT_DRIVERS
        .iter()
        .filter(|spec| active.iter().any(|a| a == &spec.name.to_ascii_lowercase()))
        .map(|spec| {
            crate::i18n::tf(
                "launch.diag.driver.nameLabel",
                &[spec.name.to_string(), spec.label()],
            )
        })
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

    let hvci_s = crate::i18n::t(match hvci {
        Some(1) => "launch.diag.hvci.on",
        Some(0) => "launch.diag.hvci.off",
        _ => "launch.diag.hvci.unset",
    });
    let vul_s = crate::i18n::t(match vul {
        Some(1) => "launch.diag.hvci.on",
        Some(0) => "launch.diag.hvci.off",
        _ => "launch.diag.hvci.unset",
    });
    LaunchCheckItem {
        id: "hvci".into(),
        title: crate::i18n::t("launch.diag.hvci.title"),
        status: LaunchCheckStatus::Info,
        detail: crate::i18n::tf("launch.diag.hvci.detail", &[hvci_s, vul_s]),
        hint: None,
    }
}

fn check_glyph_cfg(glyph_root: Option<&Path>) -> LaunchCheckItem {
    let Some(cfg_path) = glyph_root.map(|r| r.join("GlyphClient.cfg")) else {
        return LaunchCheckItem {
            id: "glyph_cfg".into(),
            title: crate::i18n::t("launch.diag.glyphCfg.title"),
            status: LaunchCheckStatus::Info,
            detail: crate::i18n::t("launch.diag.glyphCfg.noDir"),
            hint: None,
        };
    };
    let Ok(content) = std::fs::read_to_string(&cfg_path) else {
        return LaunchCheckItem {
            id: "glyph_cfg".into(),
            title: crate::i18n::t("launch.diag.glyphCfg.title"),
            status: LaunchCheckStatus::Info,
            detail: crate::i18n::t("launch.diag.glyphCfg.noCfg"),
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
            title: crate::i18n::t("launch.diag.glyphCfg.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::t("launch.diag.glyphCfg.steamNotRunning"),
            hint: Some(crate::i18n::t("launch.diag.glyphCfg.steamNotRunningHint")),
        };
    }
    LaunchCheckItem {
        id: "glyph_cfg".into(),
        title: crate::i18n::t("launch.diag.glyphCfg.title"),
        status: LaunchCheckStatus::Ok,
        detail: crate::i18n::tf(
            "launch.diag.glyphCfg.ok",
            &[
                use_steam.to_string(),
                crate::i18n::t(if steam_running {
                    "launch.diag.yes"
                } else {
                    "launch.diag.no"
                }),
            ],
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
                .unwrap_or_else(|_| crate::i18n::t("launch.diag.unknown"));
            LaunchCheckItem {
                id: "xigncode_log".into(),
                title: crate::i18n::t("launch.diag.xigncodeLog.title"),
                status: LaunchCheckStatus::Ok,
                detail: crate::i18n::tf(
                    "launch.diag.xigncodeLog.lastWrite",
                    &[modified, meta.len().to_string()],
                ),
                hint: None,
            }
        }
        Err(_) => LaunchCheckItem {
            id: "xigncode_log".into(),
            title: crate::i18n::t("launch.diag.xigncodeLog.title"),
            status: LaunchCheckStatus::Warn,
            detail: crate::i18n::t("launch.diag.xigncodeLog.notFound"),
            hint: Some(crate::i18n::t("launch.diag.xigncodeLog.notFoundHint")),
        },
    }
}

fn check_glyph_log(glyph_root: Option<&Path>) -> LaunchCheckItem {
    let Some(logs_dir) = glyph_root.map(|r| r.join("Logs")) else {
        return LaunchCheckItem {
            id: "glyph_log".into(),
            title: crate::i18n::t("launch.diag.glyphLog.title"),
            status: LaunchCheckStatus::Info,
            detail: crate::i18n::t("launch.diag.glyphLog.noDir"),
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
            title: crate::i18n::t("launch.diag.glyphLog.title"),
            status: LaunchCheckStatus::Info,
            detail: crate::i18n::t("launch.diag.glyphLog.noFiles"),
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
            title: crate::i18n::t("launch.diag.glyphLog.title"),
            status: LaunchCheckStatus::Ok,
            detail: format!("{} | {line}", entry.file_name().to_string_lossy()),
            hint: Some(crate::i18n::t("launch.diag.glyphLog.okHint")),
        },
        None => LaunchCheckItem {
            id: "glyph_log".into(),
            title: crate::i18n::t("launch.diag.glyphLog.title"),
            status: LaunchCheckStatus::Info,
            detail: crate::i18n::tf(
                "launch.diag.glyphLog.noLaunch",
                &[entry.file_name().to_string_lossy().to_string()],
            ),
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


mod drivers;
pub use drivers::*;
mod etw;
pub use etw::*;
#[cfg(windows)]
mod timeline;

#[cfg(test)]
mod tests;
